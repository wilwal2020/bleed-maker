//! The part of the window for turning images into vectors.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, Sender},
    },
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Button, Color32, ComboBox, CursorIcon, DragValue, Label, Layout, RichText, Sense, Slider, Stroke,
    StrokeKind, Ui, vec2,
};

use crate::{
    Mode,
    image_file::{is_image, is_pdf},
    look::{self, choices as choose_one, number, slide},
    parts::{
        scroll_controls, ListOptions, Wishes, put_last,
        Canvas, Checkers, Footer, Picked, Progress, Row, Status, View, WHOLE_SHEET, bleed_field, hint, list,
        Clearing, add_buttons, list_header, millimetres, status_line, view_buttons, warning_colour, count_saved,
    },
    picture::{Picture, draw_path},
    preview::{Photo, screen},
    settings::{Behind, Settings},
    vector::{Choices, Clear, Drawn, Source, Swatch},
    vector_worker::{self, Command, Event, ToSave},
    thumb::Thumb,
};

/// Most colours to choose from.
const MOST: usize = 32;

struct Item {
    path: PathBuf,
    status: Status,
    source: Option<Arc<Source>>,
    photo: Option<Picture<Photo>>,
    thumb: Option<Thumb>,
    /// Known once the image has been opened.
    choices: Option<Choices>,
    result: Option<Outcome>,
    progress: Option<Progress>,
    /// When it was last looked at.
    used: u64,
}

/// What came out, and the choices it was made with.
struct Outcome {
    choices: Choices,
    plain: Picture<Drawn>,
    with_bleed: Picture<Drawn>,
}

impl Item {
    fn new(path: PathBuf, status: Status) -> Self {
        Self {
            path,
            status,
            source: None,
            photo: None,
            thumb: None,
            choices: None,
            result: None,
            progress: None,
            used: 0,
        }
    }

    fn ready(&self) -> bool {
        let made = self.result.as_ref().map(|result| &result.choices);
        made.is_some() && made == self.choices.as_ref() || matches!(self.status, Status::Unreadable(_))
    }

    fn drawn(&self) -> Option<Arc<Drawn>> {
        self.result.as_ref().map(|result| result.with_bleed.preview())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Vector,
    Bleed,
    Mask,
    Original,
}

pub struct VectorMode {
    commands: Sender<Command>,
    events: Receiver<Event>,
    items: Vec<Item>,
    selected: Option<PathBuf>,
    /// The selected ones in the list, also those that aren't in the preview.
    marked: Vec<PathBuf>,
    /// Files with shapes that go to another mode.
    pub sent: Option<(Vec<PathBuf>, Mode)>,
    /// Something to say for a moment.
    pub message: Option<String>,
    bleed: f32,
    /// The smallest detail that new images start with: the one chosen last.
    pub smallest: f32,
    /// Since when something is being opened or drawn.
    busy: Option<Instant>,
    /// How many images are kept in memory.
    room: usize,
    pub saving: bool,
    /// One of the last files that were saved and closed.
    pub closed: Option<PathBuf>,
    shown: Shown,
    clearing: bool,
    view: View,
    clock: u64,
    /// What was chosen for each image at the last look, and before each change, for Ctrl+Z.
    known: std::collections::HashMap<PathBuf, Choices>,
    history: Vec<(u64, PathBuf, Choices)>,
}

impl VectorMode {
    /// Remembers what was chosen before, if it was changed since the last look.
    pub fn note_changes(&mut self) {
        for item in &self.items {
            let Some(now) = &item.choices else { continue };
            let known = self.known.entry(item.path.clone()).or_insert_with(|| now.clone());
            if known != now {
                let before = std::mem::replace(known, now.clone());
                self.history.push((crate::parts::undo_tick(), item.path.clone(), before));
            }
        }
        self.known.retain(|path, _| self.items.iter().any(|item| item.path == *path && item.choices.is_some()));
        if self.history.len() > 200 {
            self.history.drain(..50);
        }
    }

    /// When the last change that can be undone was made.
    pub fn last_change(&self) -> Option<u64> {
        self.history.last().map(|(tick, ..)| *tick)
    }

    /// Goes back to what was chosen for an image before the last change.
    pub fn undo(&mut self) {
        while let Some((_, path, before)) = self.history.pop() {
            let Some(item) = self.items.iter_mut().find(|item| item.path == path && item.choices.is_some()) else { continue };
            item.choices = Some(before.clone());
            self.known.insert(path.clone(), before);
            if self.selected.as_ref() != Some(&path) {
                self.select(path);
            }
            return;
        }
    }
    pub fn new(ctx: &egui::Context, bleed: f32, smallest: f32, room: usize) -> Self {
        let wake = ctx.clone();
        let (commands, events) = vector_worker::start(move || wake.request_repaint());
        Self {
            commands,
            events,
            items: Vec::new(),
            selected: None,
            marked: Vec::new(),
            sent: None,
            message: None,
            bleed,
            smallest,
            busy: None,
            room,
            saving: false,
            closed: None,
            shown: Shown::Vector,
            clearing: false,
            view: WHOLE_SHEET,
            clock: 0,
            known: Default::default(),
            history: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether this file is in the list.
    pub fn has(&self, file: &Path) -> bool {
        self.items.iter().any(|item| item.path == file)
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    /// Puts files that were made of `source` right below it.
    pub fn put_after(&mut self, files: &[PathBuf], source: &Path) {
        crate::parts::put_after(&mut self.items, files, source, |item| &item.path);
    }

    pub fn add(&mut self, files: Vec<PathBuf>) {
        self.clearing = false;
        for path in files.iter().cloned() {
            let status = match is_image(&path) || is_pdf(&path) {
                true => Status::Waiting,
                false => Status::Unreadable("This kind of file can't be used".into()),
            };
            let item = Item::new(path, status);
            // An image that is added again is opened again.
            match self.items.iter_mut().find(|i| i.path == item.path) {
                Some(old) if !self.saving && self.busy.is_none() => *old = item,
                Some(_) => {}
                None => self.items.push(item),
            }
        }
        // The first new one is shown.
        let new = put_last(&mut self.items, &files, |item| &item.path);
        let first = || self.items.iter().find(|i| !matches!(i.status, Status::Unreadable(_))).map(|i| i.path.clone());
        if let Some(path) = new.first().cloned().or_else(|| self.selected.is_none().then(first).flatten()) {
            self.select(path);
        }
        if !new.is_empty() {
            self.marked = new;
        }
    }

    pub fn select(&mut self, path: PathBuf) {
        if self.selected.as_ref() == Some(&path) {
            return;
        }
        self.clock += 1;
        for item in &mut self.items {
            if item.path == path {
                item.used = self.clock;
            } else {
                // Only the image on screen needs the graphics card.
                item.photo.iter_mut().for_each(Picture::leave_screen);
                if let Some(result) = &mut item.result {
                    result.plain.leave_screen();
                    result.with_bleed.leave_screen();
                }
            }
        }
        self.selected = Some(path);
        self.view = WHOLE_SHEET;
    }

    fn place(&self) -> Option<usize> {
        self.items.iter().position(|item| Some(&item.path) == self.selected.as_ref())
    }

    /// Takes what is finished and starts the next thing.
    pub fn work(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.take(event);
        }
        if self.busy.is_some() || self.saving {
            return;
        }
        for item in &mut self.items {
            if let Some(choices) = &mut item.choices
                && choices.bleed != self.bleed
            {
                choices.bleed = self.bleed;
                item.status.save_again();
            }
        }
        let open = self.items.iter().filter(|i| i.source.is_some()).count();
        let wants_work = |item: &Item| !item.ready();
        let next = self.place().filter(|&i| wants_work(&self.items[i])).or_else(|| {
            self.items.iter().position(|i| wants_work(i) && (i.source.is_some() || open < self.room))
        });
        let Some(next) = next else { return };
        if self.items[next].source.is_none() && open >= self.room {
            // Make room by closing the one that was looked at longest ago. What
            // was chosen for it is remembered.
            let oldest = self.items.iter_mut().filter(|i| i.source.is_some()).min_by_key(|i| i.used);
            if let Some(item) = oldest {
                (item.source, item.photo, item.result) = (None, None, None);
            }
        }
        let item = &mut self.items[next];
        let command = match (&item.source, &item.choices) {
            (Some(source), Some(choices)) => {
                if item.result.is_none() {
                    item.progress = Progress::new("Drawing…", 0.4, 1.0, 0.5);
                }
                Command::Draw { file: item.path.clone(), source: source.clone(), choices: choices.clone() }
            }
            _ => {
                item.progress = Progress::new("Opening…", 0.0, 0.4, 0.3);
                Command::Open(item.path.clone())
            }
        };
        self.busy = Some(Instant::now());
        let _ = self.commands.send(command);
    }

    fn take(&mut self, event: Event) {
        let (bleed, smallest) = (self.bleed, self.smallest);
        let (path, status) = match event {
            Event::Opened(path, source, photo) => {
                self.busy = None;
                if let Some(item) = self.items.iter_mut().find(|i| i.path == path) {
                    item.choices.get_or_insert_with(|| Choices { smallest, ..Choices::new(&source, bleed) });
                    item.source = Some(source);
                    item.thumb = Some(Thumb::new(&*photo));
                    item.photo = Some(Picture::new(photo));
                }
                return;
            }
            Event::Drawn(path, mut choices, plain, with_bleed) => {
                self.busy = None;
                if let Some(item) = self.items.iter_mut().find(|i| i.path == path) {
                    // Clicks that undid each other have been left out.
                    let switched = &plain.drawing.switched;
                    if let Some(now) = item.choices.as_mut().filter(|now| now.switched == choices.switched) {
                        now.switched.clone_from(switched);
                    }
                    choices.switched.clone_from(switched);
                    item.result = Some(Outcome {
                        choices,
                        plain: Picture::new(plain),
                        with_bleed: Picture::new(with_bleed),
                    });
                    item.progress = None;
                }
                return;
            }
            Event::SavingDone => {
                self.saving = false;
                return;
            }
            Event::Kept(files, mode, problem) => {
                self.message = problem;
                self.sent = (!files.is_empty()).then_some((files, mode));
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
        if let Some(item) = self.items.iter_mut().find(|i| i.path == path) {
            item.progress = match status {
                Status::Saving => Progress::new("Saving…", 0.0, 1.0, 0.8),
                _ => None,
            };
            item.status = status;
        }
    }

    /// The file on the screen, if it can be used.
    pub fn usable(&self) -> Option<&Path> {
        let usable = |item: &&Item| !matches!(item.status, Status::Unreadable(_));
        self.place().map(|at| &self.items[at]).filter(usable).map(|item| &*item.path)
    }

    /// Opens a file again after something was taken out of it.
    pub fn reopen(&mut self, ctx: &egui::Context, file: &Path) {
        let Some(item) = self.items.iter_mut().find(|item| item.path == file) else { return };
        let used = item.used;
        *item = Item { used, ..Item::new(file.to_owned(), Status::Waiting) };
        if self.busy.take().is_some() {
            // It can be about how it was before.
            let wake = ctx.clone();
            (self.commands, self.events) = vector_worker::start(move || wake.request_repaint());
        }
    }

    /// Takes these off the list.
    fn take_off(&mut self, which: impl Fn(&Item) -> bool) {
        self.items.retain(|item| !which(item));
        if !self.items.iter().any(|item| Some(&item.path) == self.selected.as_ref()) {
            self.selected = None;
            self.add(Vec::new());
        }
    }

    /// Makes files of the shapes of these, without bleed, for another mode.
    fn send(&mut self, paths: &[PathBuf], mode: Mode) {
        let files = self.items.iter().filter(|item| paths.contains(&item.path)).map(|item| ToSave {
            file: item.path.clone(),
            source: item.source.clone(),
            choices: item.choices.clone().map(|choices| Choices { bleed: 0.0, ..choices }),
            drawing: None,
            bleed: 0.0,
        });
        self.message = Some("Making the vector file…".into());
        let _ = self.commands.send(Command::Keep { files: files.collect(), mode });
    }

    fn save(&mut self, settings: &Settings, which: impl Fn(&Item) -> bool) {
        let files = self.items.iter().filter(|item| which(item)).map(|item| {
            let fits = item.result.as_ref().is_some_and(|result| Some(&result.choices) == item.choices.as_ref());
            ToSave {
                file: item.path.clone(),
                source: item.source.clone(),
                choices: item.choices.clone().map(|choices| Choices { bleed: self.bleed, ..choices }),
                drawing: item.drawn().filter(|d| fits && d.drawing.bleed == self.bleed).map(|d| d.drawing.clone()),
                bleed: self.bleed,
            }
        });
        let files = files.collect();
        self.saving = true;
        let _ = self.commands.send(Command::Save { files, saving: settings.saving.for_mode(2) });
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

    /// The list of images and what to save.
    pub fn side(&mut self, ui: &mut Ui, settings: &mut Settings) -> Wishes {
        let [choose, paste] = add_buttons(ui);
        bleed_field(ui, &mut self.bleed, !self.saving);
        ui.add_space(8.0);
        look::divider(ui);
        match list_header(ui, self.items.iter().map(|item| &item.status), &mut self.clearing, self.saving) {
            Some(Clearing::All) => {
                self.items.clear();
                (self.selected, self.clearing, self.view) = (None, false, WHOLE_SHEET);
                self.closed = None;
            }
            Some(Clearing::Saved) => self.take_off(|item| matches!(item.status, Status::Saved(_))),
            None => {}
        }

        let saved = self.items.iter().rev().find_map(|i| match &i.status {
            Status::Saved(made) => made.first().cloned(),
            _ => None,
        });
        let saved = saved.or_else(|| self.closed.clone());
        let this = self.selected.as_ref().is_some_and(|file| self.items.iter().any(|item| item.path == *file && item.status.can_save()));
        let footer = Footer {
            saving: self.saving,
            waiting: self.items.iter().filter(|item| item.status.can_save()).count(),
            output: &mut settings.saving.vector,
            as_image: Some(&mut settings.saving.as_image),
            apart: None,
            saved: saved.as_deref(),
            this,
            hidden: &mut settings.hide_saving[2],
            bleed: None,
            keep_vector: None,
            presets: None,
        };
        let room = (ui.available_height() - footer.height()).max(60.0);
        let (mut save_only, mut moved, mut background) = (None, None, false);
        let rows = self.items.iter().map(|item| Row {
            path: &item.path,
            status: &item.status,
            progress: item.progress.as_ref(),
            chosen: self.selected.as_ref() == Some(&item.path),
            ready: item.ready(),
            thumb: item.thumb.as_ref(),
        });
        let options = ListOptions {
            height: room,
            backdrop: settings.backdrop,
            mode: Mode::Vector,
            saving: self.saving,
            can_save: footer.output.any(),
        };
        match list(ui, &options, &mut self.marked, rows) {
            Some(Picked::Select(path)) => self.select(path),
            Some(Picked::Save(paths)) => save_only = Some(paths),
            Some(Picked::Remove(paths)) => self.take_off(|item| paths.contains(&item.path)),
            Some(Picked::Move(paths, mode)) => {
                self.take_off(|item| paths.contains(&item.path));
                moved = Some((paths, mode));
            }
            Some(Picked::Send(paths, mode)) => self.send(&paths, mode),
            Some(Picked::Merge(_)) => {}
            Some(Picked::Reorder(paths, before)) => crate::parts::reorder(&mut self.items, &paths, before.as_deref(), |item| &item.path),
            Some(Picked::Background(path)) => {
                self.select(path);
                background = true;
            }
            None => {}
        }
        let pressed = footer.show(ui);
        if pressed.again {
            self.save_again();
        }
        if let Some(paths) = save_only {
            self.save(settings, |item| paths.contains(&item.path) && !matches!(item.status, Status::Unreadable(_)));
        } else if pressed.save {
            self.save(settings, |item| item.status.can_save());
        } else if pressed.save_this
            && let Some(file) = self.selected.clone()
        {
            self.save(settings, |item| item.path == file && item.status.can_save());
        }
        Wishes { keep_settings: pressed.changed, paste, choose, moved, background, merge: None }
    }

    /// Touch-up's panel for the vector of the image on the screen: its bleed and colours
    /// above, how vectors are saved below. Gives true when the settings should be kept.
    pub fn panel(&mut self, ui: &mut Ui, settings: &mut Settings) -> bool {
        let saved = self.items.iter().rev().find_map(|i| match &i.status {
            Status::Saved(made) => made.first().cloned(),
            _ => None,
        });
        let saved = saved.or_else(|| self.closed.clone());
        let this = self.selected.as_ref().is_some_and(|file| self.items.iter().any(|item| item.path == *file && item.status.can_save()));
        let footer = Footer {
            saving: self.saving,
            waiting: self.items.iter().filter(|item| item.status.can_save()).count(),
            output: &mut settings.saving.vector,
            as_image: Some(&mut settings.saving.as_image),
            apart: None,
            saved: saved.as_deref(),
            this,
            hidden: &mut settings.hide_saving[2],
            bleed: None,
            keep_vector: None,
            presets: None,
        };
        let top = ui.available_rect_before_wrap();
        let low = footer.height();
        let upper = egui::Rect::from_min_max(top.min, egui::pos2(top.max.x, (top.max.y - low).max(top.min.y + 80.0)));
        ui.scope_builder(egui::UiBuilder::new().max_rect(upper), |ui| {
            bleed_field(ui, &mut self.bleed, !self.saving);
            ui.add_space(8.0);
            self.controls(ui);
        });
        let lower = egui::Rect::from_min_max(egui::pos2(top.min.x, upper.max.y), top.max);
        let pressed = ui.scope_builder(egui::UiBuilder::new().max_rect(lower), |ui| footer.show(ui)).inner;
        if pressed.again {
            self.save_again();
        }
        if pressed.save {
            self.save(settings, |item| item.status.can_save());
        } else if pressed.save_this
            && let Some(file) = self.selected.clone()
        {
            self.save(settings, |item| item.path == file && item.status.can_save());
        }
        pressed.changed
    }

    /// Forgets the vectors of files that aren't in Touch-up's list any more.
    pub fn keep_only(&mut self, keep: impl Fn(&Path) -> bool) {
        if self.items.iter().any(|item| !keep(&item.path)) {
            self.take_off(|item| !keep(&item.path));
        }
    }

    /// The colours and sizes of the image on screen.
    pub fn controls(&mut self, ui: &mut Ui) {
        let Some(place) = self.place() else { return };
        let item = &mut self.items[place];
        let (Some(source), Some(choices)) = (&item.source, &mut item.choices) else { return };
        let before = choices.clone();
        let swatches = item.result.as_ref().map(|result| result.plain.preview());
        ui.add_enabled_ui(!self.saving, |ui| {
            scroll_controls(ui, |ui| {
                colour_count(ui, source, choices);
                ui.add_space(10.0);
                if let Some(drawn) = &swatches {
                    for swatch in &drawn.drawing.swatches {
                        colour_row(ui, swatch, &drawn.drawing.swatches, choices);
                    }
                    if drawn.drawing.mask.is_empty() {
                        ui.colored_label(warning_colour(ui), "Everything is see-through now");
                    }
                }
                ui.add_space(6.0);
                if !choices.switched.is_empty() && ui.button("Undo last click").clicked() {
                    choices.switched.pop();
                }
                ui.add_space(14.0);
                sizes(ui, source, choices);
                let fresh = Choices { width: choices.width, smallest: self.smallest, ..Choices::new(source, choices.bleed) };
                ui.add_space(14.0);
                if ui.add_enabled(*choices != fresh, Button::new("Start over")).clicked() {
                    *choices = fresh;
                }
            });
        });
        // Kept for the next images, unless it only grew with the width.
        if choices.smallest != before.smallest && choices.width == before.width {
            self.smallest = choices.smallest;
        }
        if *choices != before {
            item.status.save_again();
            if choices.width != before.width {
                self.view = WHOLE_SHEET;
            }
        }
    }

    /// What to show, for the middle of the header.
    pub fn choose_shown(&mut self, ui: &mut Ui, settings: &Settings) {
        let all = [
            (Shown::Vector, "Vector", String::new()),
            (Shown::Bleed, "With bleed", String::new()),
            (Shown::Mask, "Mask path", hint(settings.path)),
            (Shown::Original, "Original", hint(settings.original)),
        ];
        choose_one(ui, &mut self.shown, &all);
    }

    pub fn view_buttons(&mut self, ui: &mut Ui) {
        let size = self.place().and_then(|i| self.items[i].result.as_ref()).map(|result| result.plain.size());
        view_buttons(ui, &mut self.view, size);
    }

    pub fn preview(&mut self, ui: &mut Ui, settings: &Settings, checkers: &mut Checkers) {
        let place = self.place();
        let (canvas, below) = Canvas::board(ui);
        // Only worth showing when it takes a while.
        let busy = self.busy.is_some_and(|since| since.elapsed() > Duration::from_millis(300));
        let can_click = matches!(self.shown, Shown::Vector | Shown::Bleed) && !self.saving;
        let ready = place.is_some_and(|i| self.items[i].result.is_some());
        let say = |ui: &mut Ui| {
            if busy {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(RichText::new("Drawing…").weak());
            } else if can_click && ready {
                let text = "Click an area to make it see-through, or to bring it back";
                ui.add(Label::new(RichText::new(text).weak()).truncate());
            }
        };
        status_line(ui, below, say);

        let shown = match () {
            () if canvas.held(ui, settings.original) => Shown::Original,
            () if canvas.held(ui, settings.path) => Shown::Mask,
            () => self.shown,
        };
        let Some(item) = place.map(|i| &mut self.items[i]) else {
            return canvas.say(ui, "Drop or paste files here");
        };
        let Some(photo) = &mut item.photo else { return };
        let Some(Outcome { plain, with_bleed, .. }) = &mut item.result else { return };
        let drawn = plain.preview();
        let drawing = &drawn.drawing;

        let sheet = plain.size();
        let spot = canvas.look(ui, &mut self.view, sheet, 64.0, true);
        let edge = vec2(1.0, 1.0) * drawing.margin as f32;
        let painter = if settings.saving.vector.trim {
            let [left, top, right, bottom] = with_bleed.preview().area.map(|v| v as f32);
            let area = egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom));
            canvas.marks(ui, spot, area, "");
            canvas.painter_on(ui, checkers, area, spot)
        } else {
            canvas.marks(ui, spot, egui::Rect::from_min_max(edge.to_pos2(), (sheet - edge).to_pos2()), "");
            canvas.painter(ui, checkers, sheet, spot)
        };
        let behind = settings.behind_path;
        if shown == Shown::Original || shown == Shown::Mask && behind == Behind::Original {
            // The image is in the middle of the sheet, at another scale.
            let (margin, scale) = (drawing.margin as f32, drawing.scale as f32);
            let middle = (spot.middle - vec2(margin, margin)) / scale;
            photo.draw(&painter, spot.centre, middle, spot.zoom * scale);
        } else if shown == Shown::Bleed || shown == Shown::Mask && behind == Behind::Bleed {
            with_bleed.draw(&painter, spot.centre, spot.middle, spot.zoom);
        } else if shown == Shown::Vector {
            plain.draw(&painter, spot.centre, spot.middle, spot.zoom);
        }
        if shown == Shown::Mask {
            draw_path(&painter, &drawing.mask, spot.centre, spot.middle, spot.zoom);
        }

        // A click switches an area between see-through and not.
        let can_click = matches!(shown, Shown::Vector | Shown::Bleed) && !self.saving;
        let on_image = |pointer| {
            let place = spot.on_sheet(pointer, ui.ctx().pixels_per_point()) - vec2(1.0, 1.0) * drawing.margin as f32;
            let size = sheet - vec2(2.0, 2.0) * drawing.margin as f32;
            let part = [place.x / size.x, place.y / size.y];
            (can_click && part.iter().all(|v| (0.0..1.0).contains(v))).then_some(part)
        };
        let over = canvas.response.hover_pos().and_then(on_image);
        if let Some(choices) = &mut item.choices
            && canvas.response.clicked()
            && let Some(part) = canvas.response.interact_pointer_pos().and_then(on_image)
        {
            choices.switched.push(part);
            item.status.save_again();
        }
        canvas.show_cursor(if over.is_some() { CursorIcon::PointingHand } else { CursorIcon::Grab });
    }
}

// ------------------------------------------------------------------- controls

fn colour_count(ui: &mut Ui, source: &Source, choices: &mut Choices) {
    ui.horizontal(|ui| {
        ui.label("Colours");
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            let suggested = source.suggested();
            if choices.count.is_some_and(|count| count != suggested)
                && ui.button("Suggested").on_hover_text(format!("{suggested} colours")).clicked()
            {
                choices.count = None;
            }
        });
    });
    let mut count = choices.count.unwrap_or(source.suggested());
    let range = 1..=source.most().clamp(2, MOST);
    let (size, layout) = (vec2(ui.available_width(), 30.0), Layout::left_to_right(egui::Align::Center));
    let slider = ui
        .allocate_ui_with_layout(size, layout, |ui| {
            let slider = Slider::new(&mut count, range.clone()).show_value(false);
            let slider = slide(ui, slider, ui.available_width() - 48.0);
            let field = DragValue::new(&mut count).range(range).speed(0.1);
            slider | ui.add(field)
        })
        .inner;
    slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, "Number of colours"));
    if slider.changed() {
        choices.count = Some(count);
    }
}

fn on_screen(ink: [u8; 4]) -> Color32 {
    let [r, g, b] = screen(ink).map(|v| v as u8);
    Color32::from_rgb(r, g, b)
}

/// The ink that looks like this on screen, or close to it.
pub fn from_screen(rgb: [u8; 3]) -> [u8; 4] {
    let want = rgb.map(f32::from);
    let most = want.iter().copied().fold(0.0, f32::max);
    let k = 255.0 - most;
    let mut ink: [f32; 4] = [0.0, 0.0, 0.0, k];
    if most > 0.0 {
        for i in 0..3 {
            ink[i] = (most - want[i]) / most * 255.0;
        }
    }
    // The screen doesn't show inks as simply as that, so the colours are moved closer.
    for _ in 0..40 {
        let seen = screen(ink.map(|v| v.round().clamp(0.0, 255.0) as u8));
        for i in 0..3 {
            ink[i] = (ink[i] + (seen[i] - want[i]) * 0.5).clamp(0.0, 255.0);
        }
    }
    ink.map(|v| v.round().clamp(0.0, 255.0) as u8)
}

fn percent(v: u8) -> u8 {
    (f32::from(v) / 2.55).round() as u8
}

pub fn in_words(ink: [u8; 4]) -> String {
    let [c, m, y, k] = ink.map(percent);
    format!("C {c}  M {m}  Y {y}  K {k}")
}

/// A square with this colour that can be clicked.
fn colour_button(ui: &mut Ui, ink: [u8; 4], size: f32, name: String) -> egui::Response {
    let (place, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let line = if response.hovered() { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
    ui.painter().rect(place, 2.0, on_screen(ink), Stroke::new(1.0, line), StrokeKind::Inside);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    response.on_hover_cursor(CursorIcon::PointingHand)
}

const CLEAR: [(Clear, &str, &str); 3] = [
    (Clear::Keep, "Keep", ""),
    (Clear::Outside, "Clear outside", "See-through around the artwork. Inside it, the colour stays"),
    (Clear::Everywhere, "Clear everywhere", "See-through wherever this colour is"),
];

fn colour_row(ui: &mut Ui, swatch: &Swatch, all: &[Swatch], choices: &mut Choices) {
    ui.horizontal(|ui| {
        let words = in_words(swatch.ink);
        let button = colour_button(ui, swatch.ink, 30.0, format!("Change colour {words}"));
        let button = button.on_hover_text(format!("{words}\nClick to change"));
        let popup = egui::Popup::menu(&button).style(egui::style::StyleModifier::default());
        popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_width(crate::picker::FIELD.x);
            change_colour(ui, swatch, all, choices);
        });
        let share = match swatch.share * 100.0 {
            small if small < 1.0 => "<1 %".to_string(),
            share => format!("{share:.0} %"),
        };
        ui.add_sized([44.0, 30.0], Label::new(number(share).weak()));

        let mut clear = swatch.clear;
        let name = |clear: Clear| CLEAR.iter().find(|(c, ..)| *c == clear).map_or("", |(_, name, _)| name);
        let choice = ComboBox::from_id_salt(swatch.main).width(ui.available_width()).selected_text(name(clear));
        choice.show_ui(ui, |ui| {
            for (option, name, about) in CLEAR {
                let option = ui.selectable_value(&mut clear, option, name);
                if !about.is_empty() {
                    option.on_hover_text(about);
                }
            }
        });
        if clear != swatch.clear {
            choices.clear.insert(swatch.main, clear);
        }
    });
}

fn change_colour(ui: &mut Ui, swatch: &Swatch, all: &[Swatch], choices: &mut Choices) {
    let mut ink = choices.inks.get(&swatch.main).copied().unwrap_or(swatch.ink);
    // A colour square to pick from. Inks and screen colours don't turn into each other
    // exactly, so the screen colour that was picked is remembered with its ink.
    let id = ui.scope_id().with(("picked colour", swatch.main));
    let picked: Option<([u8; 3], [u8; 4])> = ui.data(|data| data.get_temp(id));
    let mut rgb = match picked {
        Some((rgb, of)) if of == ink => rgb,
        _ => {
            let seen = on_screen(ink);
            [seen.r(), seen.g(), seen.b()]
        }
    };
    let before = rgb;
    crate::picker::choose(ui, &mut rgb);
    if rgb != before {
        ink = from_screen(rgb);
        ui.data_mut(|data| data.insert_temp(id, (rgb, ink)));
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new("Hex").weak());
        let hex_id = ui.scope_id().with(("hex", swatch.main));
        let mut hex: String = ui.data(|data| data.get_temp(hex_id)).unwrap_or_else(|| crate::theme::to_hex(rgb));
        let field = ui.add(egui::TextEdit::singleline(&mut hex).desired_width(70.0).font(egui::TextStyle::Monospace));
        if field.changed()
            && let Some(typed) = crate::theme::from_hex(&hex)
        {
            ink = from_screen(typed);
            ui.data_mut(|data| data.insert_temp(id, (typed, ink)));
        }
        if field.has_focus() {
            ui.data_mut(|data| data.insert_temp(hex_id, hex));
        } else {
            ui.data_mut(|data| data.remove::<String>(hex_id));
        }
        ui.add_space(6.0);
        for (name, preset) in [("White", [0, 0, 0, 0]), ("Black", [0, 0, 0, 255])] {
            if colour_button(ui, preset, 22.0, format!("Make it {}", name.to_lowercase())).on_hover_text(name).clicked() {
                ink = preset;
            }
        }
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().button_padding = vec2(6.0, 5.0);
        let names = [("C", "Cyan"), ("M", "Magenta"), ("Y", "Yellow"), ("K", "Black")];
        for ((letter, name), value) in names.into_iter().zip(&mut ink) {
            let mut part = percent(*value);
            ui.vertical(|ui| {
                ui.label(RichText::new(letter).weak());
                let field = ui.add(DragValue::new(&mut part).range(0..=100).speed(0.5));
                field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, name));
                if field.changed() {
                    *value = (f32::from(part) * 2.55).round() as u8;
                }
            });
        }
    });
    if ink != swatch.ink {
        choices.inks.insert(swatch.main, ink);
    }
    if choices.inks.contains_key(&swatch.main) && ui.button("Back to the image's colour").clicked() {
        choices.inks.remove(&swatch.main);
    }
    if all.len() > 1 {
        ui.add_space(6.0);
        ui.label("Turn into");
        ui.horizontal_wrapped(|ui| {
            for other in all.iter().filter(|other| other.main != swatch.main) {
                let words = in_words(other.ink);
                if colour_button(ui, other.ink, 26.0, format!("Turn into {words}")).clicked() {
                    choices.joined.push((swatch.main, other.main));
                    ui.close();
                }
            }
        });
    }
}

fn sizes(ui: &mut Ui, source: &Source, choices: &mut Choices) {
    let (w, h) = source.size;
    let width = choices.width;
    millimetres(ui, "Width", &mut choices.width, 5.0..=Choices::widest(source), 0.5, true);
    // The smallest detail grows with it, so that it looks the same at every size.
    if choices.width != width && width > 0.0 {
        choices.smallest *= choices.width / width;
    }
    ui.horizontal(|ui| {
        ui.label("Height");
        ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(format!("{:.1} mm", choices.width * h as f32 / w as f32));
            ui.add_space(12.0);
        });
    });
    ui.add_space(8.0);
    let most = choices.smallest.max(5.0);
    millimetres(ui, "Smallest detail", &mut choices.smallest, 0.0..=most, 0.02, true)
        .on_hover_text("Spots smaller than this are left out");
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event as Input, Modifiers, PointerButton, Pos2, Rect};

    /// Waits until everything is drawn.
    fn finish(mode: &mut VectorMode) {
        for _ in 0..2000 {
            mode.work();
            if mode.busy.is_none() && mode.items.iter().all(Item::ready) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("it never finished");
    }

    #[test]
    fn a_picked_colour_becomes_an_ink_that_looks_like_it() {
        assert_eq!(from_screen([255, 255, 255]), [0, 0, 0, 0]);
        // Colours that can be printed. A screen shows some no ink can.
        for rgb in [[250, 210, 40], [40, 90, 150], [200, 40, 50], [30, 30, 30]] {
            let seen = screen(from_screen(rgb));
            let off = (0..3).map(|i| (seen[i] - f32::from(rgb[i])).abs()).fold(0.0, f32::max);
            assert!(off < 40.0, "{rgb:?} {seen:?}");
        }
    }

    #[test]
    fn colours_and_areas_can_be_cleared() {
        // A ring with a white middle, on white.
        let file = std::env::temp_dir().join(format!("bleed-maker-ring-{}.png", std::process::id()));
        let picture = image::RgbImage::from_fn(400, 400, |x, y| {
            let far = (x as f32 - 200.0).hypot(y as f32 - 200.0);
            image::Rgb(if (60.0..160.0).contains(&far) { [20, 60, 200] } else { [255; 3] })
        });
        picture.save(&file).unwrap();
        let ctx = Context::default();
        let mut mode = VectorMode::new(&ctx, 0.6, 0.3, 2);
        mode.add(vec![file.clone(), "notes.txt".into()]);
        finish(&mut mode);
        std::fs::remove_file(&file).unwrap();

        let shapes = |mode: &VectorMode| mode.items[0].drawn().unwrap().drawing.mask.len();
        assert_eq!(shapes(&mode), 1);
        assert!(matches!(mode.items[1].status, Status::Unreadable(_)));

        // Clicking the middle makes it see-through, clicking again brings it back.
        let settings = Settings::default();
        let mut checkers = Checkers::default();
        let mut frame = |mode: &mut VectorMode, events| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)));
            let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
            ctx.run_ui(input, |ui| mode.preview(ui, &settings, &mut checkers)).textures_delta.clear();
        };
        let middle = Pos2::new(400.0, 320.0);
        let mut click = |mode: &mut VectorMode, from: Pos2, to: Pos2| {
            let button = |pos, pressed| {
                vec![Input::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]
            };
            frame(mode, vec![Input::PointerMoved(from)]);
            frame(mode, button(from, true));
            frame(mode, vec![Input::PointerMoved(to)]);
            frame(mode, button(to, false));
            frame(mode, vec![]);
            finish(mode);
        };
        click(&mut mode, middle, middle);
        assert_eq!(shapes(&mode), 2);
        // Moving the picture isn't a click.
        click(&mut mode, middle, middle + vec2(30.0, 0.0));
        assert_eq!(shapes(&mode), 2);
        mode.view = WHOLE_SHEET;
        click(&mut mode, middle, middle + vec2(1.0, 0.0));
        assert_eq!(shapes(&mode), 1);
        assert!(mode.items[0].choices.as_ref().unwrap().switched.is_empty());

        // Or everywhere at once.
        let white = mode.items[0].drawn().unwrap().drawing.swatches.iter().find(|s| s.ink == [0; 4]).unwrap().main;
        mode.items[0].choices.as_mut().unwrap().clear.insert(white, Clear::Everywhere);
        finish(&mut mode);
        assert_eq!(shapes(&mode), 2);
        // Joined, only one colour is left, and there is no background any more.
        let choices = mode.items[0].choices.as_mut().unwrap();
        choices.clear.clear();
        choices.count = Some(1);
        finish(&mut mode);
        assert_eq!(mode.items[0].drawn().unwrap().drawing.swatches.len(), 1);
        assert_eq!(shapes(&mode), 1);
    }
}
