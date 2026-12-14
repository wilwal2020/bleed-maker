//! The part of the window for a single logo in one or more sizes, each with its own
//! bleed.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, Sender},
    },
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Button, CursorIcon, DragValue, FontId, Label, Layout, Pos2, Rect, RichText, Sense, Slider,
    Stroke, Ui, Vec2, pos2, vec2,
};

use crate::{
    image_file::{is_image, is_pdf},
    look::{self, bold, choices as choose_one, look, slide, tick},
    parts::{
        scroll_controls,
        Canvas, Checkers, Clearing, Footer, Picked, Progress, Row, Spot, Status, View, WHOLE_SHEET, add_buttons,
        choose_files, hint, list, list_header, status_line, view_buttons, warning_colour, count_saved,
    },
    picture::{Picture, draw_path},
    preview::Look,
    settings::{Behind, Settings},
    single::{Choices, Made, Size, Source, WIDEST, short},
    single_worker::{self, Command, Event, ToSave},
    thumb::Thumb,
};

/// Most sizes of one logo.
const MOST: usize = 4;
/// Pixels of files that aren't on screen to keep in memory.
const KEEP: usize = 40_000_000;
/// With fewer pixels per inch than this a print can look blurry.
const BLURRY: f64 = 150.0;
/// The longest side of the logo in the view, whatever its size on paper. All sizes are
/// shown equally large, so that they can be compared.
const LONG: f32 = 2000.0;

struct Item {
    path: PathBuf,
    status: Status,
    source: Option<Arc<Source>>,
    photo: Option<Picture>,
    thumb: Option<Thumb>,
    /// Empty until the file was opened for the first time.
    slots: Vec<Slot>,
    progress: Option<Progress>,
    /// When it was last looked at.
    used: u64,
}

/// One of the sizes.
struct Slot {
    number: u64,
    size: Size,
    made: Option<Outcome>,
    /// The choices that didn't work, and why.
    failed: Option<(Choices, String)>,
}

struct Outcome {
    made: Made,
    after: Picture,
}

impl Slot {
    fn choices(&self, trim: bool) -> Choices {
        Choices { size: self.size, trim }
    }

    fn ready(&self, trim: bool) -> bool {
        let choices = self.choices(trim);
        self.made.as_ref().is_some_and(|outcome| outcome.made.choices == choices)
            || self.failed.as_ref().is_some_and(|(failed, _)| *failed == choices)
    }
}

impl Item {
    fn new(path: PathBuf, status: Status) -> Self {
        Self { path, status, source: None, photo: None, thumb: None, slots: Vec::new(), progress: None, used: 0 }
    }

    fn is_broken(&self) -> bool {
        matches!(self.status, Status::Unreadable(_))
    }

    /// Forgets everything that takes much memory.
    fn close(&mut self) {
        (self.source, self.photo) = (None, None);
        self.slots.iter_mut().for_each(|slot| slot.made = None);
    }

    fn pixels(&self) -> usize {
        let count = |(wide, high): (usize, usize)| wide * high;
        let made = self.slots.iter().filter_map(|slot| slot.made.as_ref());
        self.source.as_ref().map_or(0, |source| count(source.preview.size()))
            + made.map(|outcome| count(outcome.made.after.size())).sum::<usize>()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Bleed,
    Mask,
    Original,
}

pub struct SingleMode {
    commands: Sender<Command>,
    events: Receiver<Event>,
    items: Vec<Item>,
    selected: Option<PathBuf>,
    /// For the first size of the next logo.
    bleed: f32,
    /// Since when something is being opened or made.
    busy: Option<Instant>,
    pub saving: bool,
    /// One of the last files that were saved and closed.
    pub closed: Option<PathBuf>,
    shown: Shown,
    clearing: bool,
    /// The middle of it is counted from the middle of the logo.
    view: View,
    /// Where the lines are that divide the picture, as a part of its width.
    lines: Vec<f32>,
    clock: u64,
}

/// What the rest of the app should do.
#[derive(Default)]
pub struct Wishes {
    pub keep_settings: bool,
    pub paste: bool,
}

impl SingleMode {
    pub fn new(ctx: &egui::Context, bleed: f32) -> Self {
        let wake = ctx.clone();
        let (commands, events) = single_worker::start(move || wake.request_repaint());
        Self {
            commands,
            events,
            items: Vec::new(),
            selected: None,
            bleed,
            busy: None,
            saving: false,
            closed: None,
            shown: Shown::Bleed,
            clearing: false,
            view: WHOLE_SHEET,
            lines: Vec::new(),
            clock: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    pub fn add(&mut self, files: Vec<PathBuf>) {
        self.clearing = false;
        // The first new one is shown.
        let new = files.iter().find(|path| is_image(path) || is_pdf(path)).cloned();
        for path in files {
            let status = match is_image(&path) || is_pdf(&path) {
                true => Status::Waiting,
                false => Status::Unreadable("This kind of file can't be used".into()),
            };
            // A file that is added again is opened again.
            match self.items.iter_mut().find(|item| item.path == path) {
                Some(old) if !self.saving && self.busy.is_none() => *old = Item::new(path, status),
                Some(_) => {}
                None => self.items.push(Item::new(path, status)),
            }
        }
        let first = || self.items.iter().find(|item| !item.is_broken()).map(|item| item.path.clone());
        if let Some(path) = new.or_else(|| self.selected.is_none().then(first).flatten()) {
            self.select(path);
        }
    }

    pub fn choose(&mut self) {
        if let Some(files) = choose_files("Choose logos") {
            self.add(files);
        }
    }

    /// Shows a logo, if it is in the list and can be used.
    pub fn show(&mut self, path: &Path) {
        if self.items.iter().any(|item| item.path == path && !item.is_broken()) {
            self.select(path.to_owned());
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
            } else {
                // Only the logo on screen needs the graphics card.
                item.photo.iter_mut().for_each(Picture::leave_screen);
                let made = item.slots.iter_mut().filter_map(|slot| slot.made.as_mut());
                made.for_each(|outcome| outcome.after.leave_screen());
            }
        }
        self.selected = Some(path);
        self.view = WHOLE_SHEET;
        self.lines.clear();
    }

    fn place(&self) -> Option<usize> {
        self.items.iter().position(|item| Some(&item.path) == self.selected.as_ref())
    }

    /// Takes what is finished and starts the next thing.
    pub fn work(&mut self, settings: &Settings) {
        while let Ok(event) = self.events.try_recv() {
            self.take(event, settings);
        }
        if self.busy.is_some() || self.saving {
            return;
        }
        let trim = settings.saving.trim;
        // The sizes of the logo on screen, and then what the others look like.
        let on_screen = self.place().filter(|&at| !self.items[at].is_broken());
        let waits = |item: &Item| item.slots.is_empty() && !item.is_broken();
        let to_make = on_screen.and_then(|at| {
            let item = &self.items[at];
            let source = item.source.as_ref()?;
            let slot = item.slots.iter().find(|slot| !slot.ready(trim))?;
            Some((at, Command::Make {
                file: item.path.clone(),
                number: slot.number,
                source: source.clone(),
                choices: slot.choices(trim),
            }))
        });
        let (at, command) = match to_make {
            Some(found) => found,
            None => {
                let to_open = on_screen.filter(|&at| self.items[at].source.is_none());
                let Some(at) = to_open.or_else(|| self.items.iter().position(waits)) else { return };
                (at, Command::Open { file: self.items[at].path.clone(), keep_rgb: settings.saving.keep_rgb })
            }
        };
        let item = &mut self.items[at];
        match command {
            Command::Open { .. } => item.progress = Progress::new("Opening…", 0.0, 0.5, 0.4),
            _ if item.slots.iter().all(|slot| slot.made.is_none()) => {
                item.progress = Progress::new("Adding bleed…", 0.5, 1.0, 0.5);
            }
            _ => {}
        }
        self.busy = Some(Instant::now());
        let _ = self.commands.send(command);
    }

    fn take(&mut self, event: Event, settings: &Settings) {
        let (path, status) = match event {
            Event::Opened(path, source) => {
                self.busy = None;
                self.clock += 1;
                let (number, bleed, trim) = (self.clock, self.bleed, settings.saving.trim);
                if let Some(item) = self.items.iter_mut().find(|item| item.path == path) {
                    if item.slots.is_empty() {
                        let size = source.own_size(true, bleed, trim);
                        item.slots.push(Slot { number, size, made: None, failed: None });
                    }
                    item.thumb = Some(Thumb::new(&*source.preview));
                    item.photo = Some(Picture::new(source.preview.clone()));
                    item.source = Some(source);
                    item.progress = None;
                }
                self.make_room();
                return;
            }
            Event::Made(path, number, result) => {
                self.busy = None;
                let item = self.items.iter_mut().find(|item| item.path == path);
                if let Some(item) = item {
                    item.progress = None;
                    if let Some(slot) = item.slots.iter_mut().find(|slot| slot.number == number) {
                        match result {
                            Ok(made) => {
                                let after = Picture::new(made.after.clone());
                                (slot.made, slot.failed) = (Some(Outcome { made, after }), None);
                            }
                            Err(why) => slot.failed = Some((slot.choices(settings.saving.trim), why)),
                        }
                    }
                }
                self.make_room();
                return;
            }
            Event::SavingDone => {
                self.saving = false;
                return;
            }
            Event::Unreadable(path, why) => {
                self.busy = None;
                (path, Status::Unreadable(why))
            }
            Event::Saving(path) => (path, Status::Saving),
            Event::Saved(path, to) => (path, Status::Saved(to)),
            Event::NotSaved(path, why) => (path, Status::NotSaved(why)),
        };
        if let Some(item) = self.items.iter_mut().find(|item| item.path == path) {
            item.progress = match status {
                Status::Saving => Progress::new("Saving…", 0.0, 1.0, 0.8 * item.slots.len().max(1) as f32),
                _ => None,
            };
            item.status = status;
        }
    }

    /// Closes what was looked at longest ago, if it takes too much memory.
    fn make_room(&mut self) {
        let selected = self.selected.as_ref();
        loop {
            let others = || self.items.iter().enumerate().filter(|(_, i)| Some(&i.path) != selected && i.source.is_some());
            if others().map(|(_, item)| item.pixels()).sum::<usize>() <= KEEP {
                return;
            }
            let Some((oldest, _)) = others().min_by_key(|(_, item)| item.used) else { return };
            self.items[oldest].close();
        }
    }

    /// Opens every file again, with the other kind of colours. The sizes stay.
    pub fn open_again(&mut self, ctx: &egui::Context) {
        // Whatever is still being made has the old colours, and goes nowhere.
        let wake = ctx.clone();
        (self.commands, self.events) = single_worker::start(move || wake.request_repaint());
        self.busy = None;
        for item in &mut self.items {
            item.close();
            (item.progress, item.thumb) = (None, None);
        }
    }

    /// Takes these off the list.
    fn take_off(&mut self, which: impl Fn(&Item) -> bool) {
        self.items.retain(|item| !which(item));
        if self.place().is_none() {
            self.selected = None;
            self.add(Vec::new());
        }
    }

    fn save(&mut self, settings: &Settings, which: impl Fn(&Item) -> bool) {
        let files = self.items.iter().filter(|item| which(item)).map(|item| ToSave {
            file: item.path.clone(),
            source: item.source.clone(),
            sizes: item.slots.iter().map(|s| (s.size, s.made.as_ref().map(|outcome| outcome.made.clone()))).collect(),
            bleed: self.bleed,
        });
        let files = files.collect();
        self.saving = true;
        let _ = self.commands.send(Command::Save { files, saving: settings.saving.clone() });
    }

    /// Takes the saved files off the list, and tells how many those were.
    pub fn close_saved(&mut self) -> usize {
        let (count, made) = count_saved(self.items.iter().map(|item| &item.status));
        self.closed = made.or(self.closed.take());
        self.take_off(|item| matches!(item.status, Status::Saved(_)));
        count
    }

    /// Puts files that were already saved back in line.
    pub fn save_again(&mut self) {
        self.items.iter_mut().for_each(|item| item.status.save_again());
    }

    // --------------------------------------------------------------- screens

    /// The list of logos and what to save.
    pub fn side(&mut self, ui: &mut Ui, settings: &mut Settings) -> Wishes {
        let [add, paste] = add_buttons(ui);
        if add {
            self.choose();
        }
        match list_header(ui, self.items.iter().map(|item| &item.status), &mut self.clearing, self.saving) {
            Some(Clearing::All) => {
                self.items.clear();
                (self.selected, self.clearing, self.view) = (None, false, WHOLE_SHEET);
                self.closed = None;
            }
            Some(Clearing::Saved) => self.take_off(|item| matches!(item.status, Status::Saved(_))),
            None => {}
        }

        let saved = self.items.iter().rev().find_map(|item| match &item.status {
            Status::Saved(made) => made.first().cloned(),
            _ => None,
        });
        let saved = saved.or_else(|| self.closed.clone());
        let footer = Footer {
            saving: self.saving,
            waiting: self.items.iter().filter(|item| item.status.can_save()).count(),
            output: &mut settings.saving.single,
            as_image: None,
            with_original: true,
            close_saved: &mut settings.close_saved,
            saved: saved.as_deref(),
        };
        let room = (ui.available_height() - footer.height()).max(60.0);
        let mut save_only = None;
        let rows = self.items.iter().map(|item| Row {
            path: &item.path,
            status: &item.status,
            progress: item.progress.as_ref(),
            chosen: self.selected.as_ref() == Some(&item.path),
            ready: item.is_broken() || !item.slots.is_empty(),
            thumb: item.thumb.as_ref(),
        });
        let can_save = !self.saving && footer.output.any();
        match list(ui, room, settings.backdrop, can_save, rows) {
            Some(Picked::Select(path)) => self.select(path),
            Some(Picked::Save(path)) => save_only = Some(path),
            Some(Picked::Remove(path)) if !self.saving => self.take_off(|item| item.path == path),
            _ => {}
        }
        let pressed = footer.show(ui);
        if pressed.again {
            self.save_again();
        }
        if let Some(path) = save_only {
            self.save(settings, |item| item.path == path);
        } else if pressed.save {
            self.save(settings, |item| item.status.can_save());
        }
        Wishes { keep_settings: pressed.changed, paste }
    }

    /// The sizes of the logo on screen. Gives true when the settings should be kept.
    pub fn controls(&mut self, ui: &mut Ui, settings: &mut Settings) -> bool {
        let before = (settings.saving.trim, settings.divided);
        ui.add_enabled_ui(!self.saving, |ui| {
            scroll_controls(ui, |ui| self.all_controls(ui, settings));
        });
        if settings.saving.trim != before.0 {
            self.save_again();
            self.view = WHOLE_SHEET;
        }
        (settings.saving.trim, settings.divided) != before
    }

    fn all_controls(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let trim = &mut settings.saving.trim;
        tick(ui, trim, "No empty space around the logo")
            .on_hover_text("The page ends right at the logo and its bleed, instead of where the file ends");
        let trim = *trim;
        ui.add_space(8.0);
        look::divider(ui);
        ui.add_space(8.0);

        let Some(at) = self.place() else { return };
        let item = &mut self.items[at];
        let Some(source) = item.source.clone() else { return };
        let count = item.slots.len();
        let (mut remove, mut changed) = (None, false);
        for (number, slot) in item.slots.iter_mut().enumerate() {
            let name = if count > 1 { format!("Size {}", number + 1) } else { "Size".into() };
            ui.push_id(slot.number, |ui| {
                let (off, new) = size_controls(ui, &name, count > 1, slot, &source, trim);
                changed |= new;
                if off {
                    remove = Some(number);
                }
            });
            ui.add_space(8.0);
            look::divider(ui);
            ui.add_space(8.0);
        }
        if changed && let Some(slot) = item.slots.first() {
            // The next logo starts with it.
            self.bleed = slot.size.bleed;
        }
        if let Some(number) = remove {
            item.slots.remove(number);
            (changed, self.view) = (true, WHOLE_SHEET);
            self.lines.clear();
        }
        if count < MOST && remove.is_none() {
            let name = ["Add second size", "Add third size", "Add fourth size"][count.clamp(1, 3) - 1];
            if ui.add_sized([ui.available_width(), 34.0], Button::new(name)).clicked() {
                self.clock += 1;
                let last = item.slots.last().map_or(source.own_size(true, self.bleed, trim), |slot| slot.size);
                let (least, most) = source.sizes(last.tall, trim);
                // Half of the last one, on a whole number if possible.
                let half = if last.cm >= 4.0 { (last.cm / 2.0).round() } else { last.cm / 2.0 };
                let size = Size { cm: half.clamp(least, most), ..last };
                item.slots.push(Slot { number: self.clock, size, made: None, failed: None });
                (changed, self.view) = (true, WHOLE_SHEET);
                self.lines.clear();
            }
        }
        if changed {
            item.status.save_again();
        }
        if item.slots.len() > 1 {
            ui.add_space(12.0);
            ui.label(bold("View", 13.5));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let ways = [
                    (false, "Separate", "Every size has its own picture. They move and zoom together"),
                    (true, "Divided", "One picture with a line between the sizes. Drag the line to move it"),
                ];
                for (divided, name, about) in ways {
                    if look::choice(ui, name, settings.divided == divided).on_hover_text(about).clicked() {
                        settings.divided = divided;
                        self.view = WHOLE_SHEET;
                    }
                }
            });
            ui.add_space(4.0);
            let about = "Every size is shown equally large, so that you can compare the bleed.";
            ui.add(Label::new(RichText::new(about).weak()).wrap());
        }
    }

    /// What to show, for the middle of the header.
    pub fn choose_shown(&mut self, ui: &mut Ui, settings: &Settings) {
        let all = [
            (Shown::Bleed, "With bleed", String::new()),
            (Shown::Mask, "Mask path", hint(settings.path)),
            (Shown::Original, "Original", hint(settings.original)),
        ];
        choose_one(ui, &mut self.shown, &all);
    }

    pub fn view_buttons(&mut self, ui: &mut Ui) {
        let before = self.view;
        view_buttons(ui, &mut self.view, None);
        if self.view.zoom == Some(1.0) && before.zoom != Some(1.0) {
            // Every pixel of the first size.
            let made = self.place().and_then(|at| self.items[at].slots.iter().find_map(|slot| slot.made.as_ref()));
            let middle = if before.zoom.is_some() { before.middle } else { Vec2::ZERO };
            self.view = View { middle, zoom: made.map(|outcome| 1.0 / scale_of(&outcome.made)) };
        }
    }

    pub fn preview(&mut self, ui: &mut Ui, settings: &Settings, checkers: &mut Checkers) {
        let (canvas, below) = Canvas::board(ui);
        // Only worth showing when it takes a while.
        let busy = self.busy.is_some_and(|since| since.elapsed() > Duration::from_millis(300));
        if self.busy.is_some() && !busy {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        let on_screen = self.place();
        let waiting = on_screen.is_some_and(|at| {
            let item = &self.items[at];
            item.slots.is_empty() || item.slots.iter().any(|slot| !slot.ready(settings.saving.trim))
        });
        status_line(ui, below, |ui| {
            if busy && waiting {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(RichText::new("Adding bleed…").weak());
            }
        });
        let shown = match () {
            () if canvas.held(ui, settings.original) => Shown::Original,
            () if canvas.held(ui, settings.path) => Shown::Mask,
            () => self.shown,
        };
        let Some(item) = on_screen.map(|at| &mut self.items[at]) else {
            return canvas.say(ui, "Drop or paste a logo here");
        };
        let count = item.slots.len();
        let (Some(source), Some(photo)) = (&item.source, &mut item.photo) else { return };
        let made = || item.slots.iter().filter_map(|slot| slot.made.as_ref().map(|outcome| &outcome.made));
        let Some(first) = made().next() else {
            let why = item.slots.iter().find_map(|slot| slot.failed.as_ref());
            return canvas.say(ui, why.map_or("", |(_, why)| why));
        };

        // All of them in one measure, counted from the middle of the logo.
        let around = made().map(page_in_view).reduce(Rect::union).unwrap_or(Rect::ZERO);
        let divided = settings.divided && count > 1;
        let spaces = if divided { vec![canvas.space; count] } else { split(canvas.space, around.size(), count) };
        // Where the logo goes in that, below the name of the size.
        let below_name = |mut space: Rect| {
            space.min.y += if count > 1 { NAME } else { 0.0 };
            space
        };
        let pointer = canvas.response.hover_pos();
        let active = spaces.iter().position(|space| pointer.is_some_and(|pointer| space.contains(pointer))).unwrap_or(0);
        let corner = around.min.to_vec2();
        let mut view = View { middle: self.view.middle - corner, zoom: self.view.zoom };
        let closest = 32.0 / made().map(scale_of).fold(scale_of(first), f32::min);
        let spot = canvas.part(below_name(spaces[active])).look(ui, &mut view, around.size(), closest, true);
        self.view = View { middle: view.middle + corner, zoom: view.zoom };

        // What every size gets of the window.
        let strips = if divided {
            let whole = canvas.part(below_name(canvas.space)).fit(ui, around.size()).min(canvas.space.width());
            if self.lines.len() != count - 1 {
                self.lines = (1..count).map(|i| i as f32 / count as f32).collect();
            }
            divide(ui, canvas.space, whole, &mut self.lines)
        } else {
            spaces.clone()
        };
        let line = look(ui).line;
        for (number, slot) in item.slots.iter_mut().enumerate() {
            let (space, strip) = (spaces[number], strips[number]);
            if strip.width() < 1.0 {
                continue;
            }
            let part = canvas.part(strip);
            let Some(outcome) = &mut slot.made else {
                part.say(ui, if slot.failed.is_some() { "" } else { "Adding bleed…" });
                continue;
            };
            let scale = scale_of(&outcome.made);
            let middle = middle_of(&outcome.made);
            let place = Spot {
                centre: below_name(space).center(),
                middle: (spot.middle + corner) / scale + middle,
                zoom: spot.zoom * scale,
            };
            let page = outcome.after.size();
            if divided {
                let pixels = ui.ctx().pixels_per_point();
                let [from, to] = [Vec2::ZERO, page].map(|corner| place.in_window(corner, pixels));
                let painter = ui.painter().with_clip_rect(strip);
                look::crop_marks(&painter, Rect::from_min_max(from, to), look(ui).marks);
            } else {
                let rgb = if outcome.made.after.sheet().rgb { "RGB" } else { "CMYK" };
                let about = format!(" · 300 dpi · {rgb}");
                part.marks(ui, place, Rect::from_min_size(Pos2::ZERO, page), &about);
            }
            let painter = part.painter(ui, checkers, page, place);
            let behind = settings.behind_path;
            if shown == Shown::Original || shown == Shown::Mask && behind == Behind::Original {
                // It is in its file at another scale.
                let [left, top, right, bottom] = source.logo.map(|v| v as f32);
                let [from, _, to, _] = outcome.made.logo.map(|v| v as f32);
                let times = (to - from) / (right - left);
                let own = vec2(left + right, top + bottom) / 2.0 + (place.middle - middle) / times;
                photo.draw(&painter, place.centre, own, place.zoom * times);
            } else if shown == Shown::Bleed || behind == Behind::Bleed {
                outcome.after.draw(&painter, place.centre, place.middle, place.zoom);
            }
            if shown == Shown::Mask {
                draw_path(&painter, &outcome.made.mask, place.centre, place.middle, place.zoom);
            }
            if count > 1 {
                caption(ui, strip, &slot.size);
            }
            if !divided && count > 1 {
                let edge = Stroke::new(1.0, line);
                ui.painter().rect_stroke(space, 0.0, edge, egui::StrokeKind::Inside);
            }
        }
        if divided {
            for strip in &strips[1..] {
                draw_line(ui, strip.left(), canvas.space);
            }
        }
        // The line has its own cursor.
        let on_line = divided && pointer.is_some_and(|pointer| strips[1..].iter().any(|s| (s.left() - pointer.x).abs() < GRIP));
        if !on_line {
            canvas.show_cursor(CursorIcon::Grab);
        }
    }
}

// ---------------------------------------------------------------------- view

fn middle_of(made: &Made) -> Vec2 {
    let [left, top, right, bottom] = made.logo.map(|v| v as f32);
    vec2(left + right, top + bottom) / 2.0
}

/// How much larger it is in the view than in its own pixels.
fn scale_of(made: &Made) -> f32 {
    let [left, top, right, bottom] = made.logo;
    LONG / (right - left).max(bottom - top) as f32
}

/// The page around the middle of the logo.
fn page_in_view(made: &Made) -> Rect {
    let (wide, high) = made.after.size();
    let (middle, scale) = (middle_of(made), scale_of(made));
    Rect::from_min_max((-middle * scale).to_pos2(), ((vec2(wide as f32, high as f32) - middle) * scale).to_pos2())
}

/// Equal parts of the window for this many pictures, so that they get as large as
/// possible.
fn split(space: Rect, page: Vec2, count: usize) -> Vec<Rect> {
    let part = |columns: usize| vec2(space.width() / columns as f32, space.height() / (count.div_ceil(columns)) as f32);
    let zoom = |columns: &usize| {
        let room = (part(*columns) - vec2(0.0, NAME) - Vec2::splat(2.0 * look::AROUND)).max(Vec2::splat(1.0));
        (room.x / page.x).min(room.y / page.y)
    };
    let full = (1..=count).filter(|columns| count.is_multiple_of(*columns));
    let columns = full.max_by(|a, b| zoom(a).total_cmp(&zoom(b))).unwrap_or(1);
    let size = part(columns);
    let place = |i: usize| space.min + vec2((i % columns) as f32, (i / columns) as f32) * size;
    (0..count).map(|i| Rect::from_min_size(place(i), size)).collect()
}

/// Height of the name of a size.
const NAME: f32 = 26.0;

/// How far beside a line it can still be dragged.
const GRIP: f32 = 8.0;

/// The strips between the lines, which can be dragged. Their places are parts of `whole`,
/// the width in the middle of the window.
fn divide(ui: &mut Ui, space: Rect, whole: f32, lines: &mut [f32]) -> Vec<Rect> {
    let (from, middle) = (space.center().x - whole / 2.0, space.center().y);
    for i in 0..lines.len() {
        let x = from + lines[i] * whole;
        let grip = Rect::from_center_size(pos2(x, middle), vec2(2.0 * GRIP, space.height()));
        let response = ui.interact(grip, ui.scope_id().with(("line", i)), Sense::drag());
        if let Some(pointer) = response.interact_pointer_pos().filter(|_| response.dragged()) {
            // Never past the next one or out of the window.
            let least = if i == 0 { space.left() } else { from + lines[i - 1] * whole } + 2.0 * GRIP;
            let most = lines.get(i + 1).map_or(space.right(), |next| from + next * whole) - 2.0 * GRIP;
            lines[i] = (pointer.x.clamp(least, most.max(least)) - from) / whole;
        }
        response.on_hover_cursor(CursorIcon::ResizeHorizontal);
    }
    let places: Vec<f32> = lines.iter().map(|at| (from + at * whole).clamp(space.left(), space.right()).round()).collect();
    let starts = std::iter::once(space.left()).chain(places.iter().copied());
    let ends = places.iter().copied().chain([space.right()]);
    let strip = |(left, right)| Rect::from_min_max(pos2(left, space.top()), pos2(right, space.bottom()));
    starts.zip(ends).map(strip).collect()
}

/// A line with a handle in the middle.
fn draw_line(ui: &Ui, x: f32, space: Rect) {
    let look = look(ui);
    let painter = ui.painter().with_clip_rect(space);
    painter.vline(x, space.y_range(), Stroke::new(4.0, look.header));
    painter.vline(x, space.y_range(), Stroke::new(2.0, look.accent));
    let handle = Rect::from_center_size(pos2(x, space.center().y), vec2(10.0, 36.0));
    painter.rect(handle, 2.0, look.accent, Stroke::new(1.0, look.header), egui::StrokeKind::Outside);
}

/// Which size this is, in the corner of its part of the window.
fn caption(ui: &Ui, space: Rect, size: &Size) {
    let look = look(ui);
    let text = format!("{} · {} mm bleed", size.name(), short(size.bleed));
    let text = ui.painter().layout_no_wrap(text, FontId::proportional(13.0), look.ink);
    let place = Rect::from_min_size(space.min, vec2(text.size().x + 20.0, NAME));
    let painter = ui.painter().with_clip_rect(space);
    painter.rect_filled(place, 0.0, look.header);
    painter.galley(place.min + vec2(10.0, (NAME - text.size().y) / 2.0), text, look.ink);
}

// ------------------------------------------------------------------ controls

/// Everything for one size. Tells whether it should go, and whether it was changed.
fn size_controls(ui: &mut Ui, name: &str, can_go: bool, slot: &mut Slot, source: &Source, trim: bool) -> (bool, bool) {
    let before = slot.size;
    let size = &mut slot.size;
    let mut remove = false;
    let line = |ui: &mut Ui, show: &mut dyn FnMut(&mut Ui)| {
        let room = vec2(ui.available_width(), 30.0);
        ui.allocate_ui_with_layout(room, Layout::left_to_right(Align::Center), |ui| show(ui));
    };
    line(ui, &mut |ui| {
        ui.label(bold(name, 13.5));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if can_go {
                ui.visuals_mut().widgets.inactive.fg_stroke.color = look(ui).soft;
                remove = ui.add(Button::new("Remove").frame(false)).clicked();
            }
        });
    });
    let both = source.both_sides(*size);
    line(ui, &mut |ui| {
        let (least, most) = source.sizes(size.tall, trim);
        let field = DragValue::new(&mut size.cm)
            .range(least..=most)
            .speed(0.05)
            .fixed_decimals(1)
            .update_while_editing(false)
            .suffix(" cm");
        let field = ui.add_sized([92.0, 28.0], field);
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, format!("{name} in cm")));
        field.on_hover_text(format!("Click to type, or drag. At most {} cm for this logo", short(most)));
        ui.add_space(4.0);
        for (tall, text) in [(true, "tall"), (false, "wide")] {
            if ui.radio(size.tall == tall, text).clicked() && size.tall != tall {
                // It stays as large as it was.
                let (least, most) = source.sizes(tall, trim);
                (size.tall, size.cm) = (tall, both[usize::from(tall)].clamp(least, most));
            }
        }
    });
    let [wide, high] = source.both_sides(*size).map(short);
    ui.label(RichText::new(format!("{wide} × {high} cm, without the bleed")).weak());
    if size.cm >= source.sizes(size.tall, trim).1 {
        ui.label(RichText::new("This is the largest it can be").weak());
    }
    ui.add_space(2.0);
    line(ui, &mut |ui| {
        ui.label("Bleed");
        ui.add_space(4.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let range = 0.1..=WIDEST;
            let field = DragValue::new(&mut size.bleed).range(range.clone()).speed(0.02).fixed_decimals(1);
            let field = ui.add_sized([74.0, 28.0], field.update_while_editing(false).suffix(" mm"));
            field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, format!("{name} bleed")));
            let slider = Slider::new(&mut size.bleed, range).step_by(0.1).show_value(false);
            let slider = slide(ui, slider, ui.available_width() - 4.0);
            slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, format!("{name} bleed")));
        });
    });
    if let Some(dpi) = source.sharpness(*size).filter(|dpi| *dpi < BLURRY) {
        let text = format!("Only {dpi:.0} pixels per inch at this size, so it can look blurry");
        ui.add(Label::new(RichText::new(text).color(warning_colour(ui))).wrap());
    }
    if let Some((_, why)) = &slot.failed {
        ui.add(Label::new(RichText::new(why).color(warning_colour(ui))).wrap());
    }
    (remove, slot.size != before)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event as Input, Modifiers, PointerButton};

    /// Waits until everything is made.
    fn finish(mode: &mut SingleMode, settings: &Settings) {
        for _ in 0..4000 {
            mode.work(settings);
            let ready = |item: &Item| item.is_broken() || !item.slots.is_empty();
            let at = mode.place().unwrap();
            let made = mode.items[at].slots.iter().all(|slot| slot.ready(settings.saving.trim));
            if mode.busy.is_none() && made && mode.items.iter().all(ready) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("it never finished");
    }

    #[test]
    fn every_size_has_its_own_bleed_and_they_move_together() {
        let file = std::env::temp_dir().join(format!("bleed-maker-sizes-{}.png", std::process::id()));
        let picture = image::RgbaImage::from_fn(500, 600, |x, y| {
            let inside = (100..400).contains(&x) && (100..500).contains(&y);
            image::Rgba(if inside { [20, 60, 200, 255] } else { [0; 4] })
        });
        picture.save(&file).unwrap();
        let ctx = Context::default();
        let mut settings = Settings::default();
        let mut mode = SingleMode::new(&ctx, 1.0);
        mode.add(vec![file.clone(), "notes.txt".into()]);
        finish(&mut mode, &settings);
        std::fs::remove_file(&file).unwrap();
        assert!(mode.items[1].is_broken());
        assert!((mode.items[0].slots[0].size.cm - 400.0 / 300.0 * 2.54).abs() < 0.01);

        let frame = |mode: &mut SingleMode, settings: &Settings, events| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)));
            let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
            let mut checkers = Checkers::default();
            let _ = ctx.run_ui(input, |ui| mode.preview(ui, settings, &mut checkers));
        };
        frame(&mut mode, &settings, vec![]);
        let size = Size { tall: true, cm: 6.0, bleed: 4.0 };
        mode.items[0].slots.push(Slot { number: 99, size, made: None, failed: None });
        finish(&mut mode, &settings);
        let logos: Vec<[usize; 4]> = mode.items[0].slots.iter().map(|slot| slot.made.as_ref().unwrap().made.logo).collect();
        // 1 mm is 12 pixels, 4 mm is 48.
        assert_eq!([logos[0][0], logos[1][0]], [12, 48]);

        // Moving one moves the other, in both ways to look at them.
        for divided in [false, true] {
            settings.divided = divided;
            mode.view = WHOLE_SHEET;
            frame(&mut mode, &settings, vec![]);
            let zoomed_out = mode.view;
            let (from, to) = (pos2(600.0, 200.0), pos2(650.0, 260.0));
            let button = |pos, pressed| {
                vec![Input::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]
            };
            frame(&mut mode, &settings, vec![Input::PointerMoved(from)]);
            frame(&mut mode, &settings, button(from, true));
            frame(&mut mode, &settings, vec![Input::PointerMoved(to)]);
            frame(&mut mode, &settings, button(to, false));
            let moved = (zoomed_out.middle - mode.view.middle) * mode.view.zoom.unwrap();
            assert!((moved - (to - from)).length() < 1.0, "{moved:?}");
        }

        // The line between them can be dragged instead.
        mode.view = WHOLE_SHEET;
        frame(&mut mode, &settings, vec![]);
        let (from, to) = (pos2(400.0, 100.0), pos2(460.0, 120.0));
        let button = |pos, pressed| {
            vec![Input::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]
        };
        assert_eq!(mode.lines, [0.5]);
        frame(&mut mode, &settings, vec![Input::PointerMoved(from)]);
        frame(&mut mode, &settings, button(from, true));
        frame(&mut mode, &settings, vec![Input::PointerMoved(to)]);
        frame(&mut mode, &settings, button(to, false));
        assert!(mode.lines[0] > 0.55 && mode.view.zoom.is_none(), "{:?}", mode.lines);
    }

    #[test]
    fn the_window_is_split_to_fit() {
        let space = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0));
        let sizes = |page, count| split(space, page, count).iter().map(|part| part.size()).collect::<Vec<_>>();
        // Tall ones go beside each other, wide ones below.
        assert_eq!(sizes(vec2(100.0, 300.0), 2), [vec2(500.0, 600.0); 2]);
        assert_eq!(sizes(vec2(900.0, 100.0), 2), [vec2(1000.0, 300.0); 2]);
        assert_eq!(sizes(vec2(300.0, 200.0), 4), [vec2(500.0, 300.0); 4]);
        assert_eq!(sizes(vec2(300.0, 200.0), 1), [space.size()]);
    }
}
