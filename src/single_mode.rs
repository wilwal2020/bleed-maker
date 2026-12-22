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
    Held, Mode, NOT_FIXED, PICK_A_COLOUR, SOLID_IS_ON, Tool, auto_button, before_button,
    bleed::Fix,
    card::plain_colour,
    fix_controls,
    image_file::{is_image, is_pdf},
    look::{self, bold, choices as choose_one, look, slide, tick},
    parts::{
        scroll_controls,
        ListOptions, Wishes, put_last,
        Canvas, Checkers, Footer, Picked, Pressed, Progress, Row, Spot, Status, View, WHOLE_SHEET,
        hint, list, status_line, view_buttons, warning_colour, count_saved,
    },
    picture::{Picture, draw_path},
    preview::Look,
    outline::Solid,
    settings::{Behind, Hold, MOST_SIZES, NewSize, Settings},
    sheet::DPI,
    single::{Choices, Extra, Made, Size, Source, WIDEST, short},
    lasso::{self, Lasso, new_lasso, on_logo as on_logo_box},
    worker::{self, Suspect},
    single_worker::{self, Command, Event, ToSave, largest_of},
    thumb::Thumb,
};

/// Most sizes of one logo.
const MOST: usize = MOST_SIZES;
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
    /// Parts that were drawn around, and parts of the logo with settings of their own,
    /// for every size.
    extra: Extra,
    /// The size and room around it that those parts belong to: the largest.
    parts_of: Option<(Size, bool)>,
    /// What the logos with bad bleed were looked for on: the largest size, with or
    /// without room around it.
    bad: Option<(Size, bool)>,
    /// What was found there, until the bar takes it: the logos, a small picture of the
    /// size and where the logo is on it.
    found: Option<(Vec<Suspect>, Thumb, [usize; 4])>,
}

/// One of the sizes.
struct Slot {
    number: u64,
    size: Size,
    made: Option<Outcome>,
    /// The one before that, if it only differs in what was done at the edge.
    other: Option<Outcome>,
    /// The choices that didn't work, and why.
    failed: Option<(Choices, String)>,
    /// What is done at the edge.
    fix: Fix,
    /// Shown without that for a moment.
    back: bool,
    /// The fix that was found automatically, and the one before it.
    found: Option<(Fix, Fix)>,
    /// Whether it keeps the size the logo has in its file.
    original: bool,
    /// The colour that most of the edge has, once that was asked for.
    outline: Option<[u8; 3]>,
    /// The largest size of the logo, whose bleed this one's looks like.
    like: Option<Size>,
    /// The size it had before it kept the size of the logo in its file, to go back to.
    kept: Option<Size>,
    /// What tells apart the lassos and parts with settings of their own.
    extra: u64,
    /// The outline the file has from Touch-up.
    ring: Option<crate::ring::Ring>,
}

struct Outcome {
    made: Made,
    after: Picture,
}

/// Larger ones are made again instead of being kept.
const KEEP_OTHER: usize = 12_000_000;

impl Slot {
    fn new(number: u64, size: Size, fix: Fix) -> Self {
        Self { number, size, made: None, other: None, failed: None, fix, back: false, found: None, outline: None, original: false, like: None, kept: None, extra: 0, ring: None }
    }

    fn choices(&self, trim: bool) -> Choices {
        match self.back {
            true => Choices { size: self.size, fix: Fix::nothing(0), trim, like: self.like, extra: 0, ring: self.ring },
            false => Choices { size: self.size, fix: self.fix, trim, like: self.like, extra: self.extra, ring: self.ring },
        }
    }

    fn is_fixed(&self) -> bool {
        self.fix != Fix::nothing(0) || self.extra != 0
    }

    fn is_found(&self) -> bool {
        self.found.is_some_and(|(fix, before)| fix == self.fix && before != fix)
    }

    /// Takes the one before that if it is the one that is wanted now.
    fn swap(&mut self, trim: bool) {
        let choices = self.choices(trim);
        if self.made.as_ref().is_none_or(|outcome| outcome.made.choices != choices)
            && self.other.as_ref().is_some_and(|outcome| outcome.made.choices == choices)
        {
            std::mem::swap(&mut self.made, &mut self.other);
            self.other.iter_mut().for_each(|outcome| outcome.after.leave_screen());
        }
    }

    fn set_made(&mut self, made: Made) {
        let after = Picture::new(made.after.clone());
        let (wide, high) = made.after.size();
        let same = |outcome: &Outcome| {
            let before = &outcome.made.choices;
            wide * high <= KEEP_OTHER && (before.size, before.trim) == (made.choices.size, made.choices.trim)
        };
        self.other = self.made.take().filter(same);
        self.other.iter_mut().for_each(|outcome| outcome.after.leave_screen());
        (self.made, self.failed) = (Some(Outcome { made, after }), None);
    }

    fn ready(&self, trim: bool) -> bool {
        let choices = self.choices(trim);
        self.made.as_ref().is_some_and(|outcome| outcome.made.choices == choices)
            || self.failed.as_ref().is_some_and(|(failed, _)| *failed == choices)
    }
}

impl Item {
    fn new(path: PathBuf, status: Status) -> Self {
        Self { path, status, source: None, photo: None, thumb: None, slots: Vec::new(), progress: None, used: 0, extra: Extra::default(), parts_of: None, bad: None, found: None }
    }

    fn is_broken(&self) -> bool {
        matches!(self.status, Status::Unreadable(_))
    }

    /// Forgets everything that takes much memory.
    fn close(&mut self) {
        (self.source, self.photo) = (None, None);
        self.slots.iter_mut().for_each(|slot| (slot.made, slot.other) = (None, None));
    }

    fn pixels(&self) -> usize {
        let count = |(wide, high): (usize, usize)| wide * high;
        let made = self.slots.iter().flat_map(|slot| slot.made.iter().chain(&slot.other));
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
    /// The selected ones in the list, also those that aren't in the preview.
    marked: Vec<PathBuf>,
    /// The size that was clicked, and what the mouse wheel changes for that.
    picked: Option<u64>,
    /// A part of the logo that was clicked, as a part of the largest size, to give it
    /// settings of its own at every size.
    part: Option<usize>,
    wheel: Option<Tool>,
    notches: f32,
    /// The size that is being fixed, or waits for that.
    fixing: Option<u64>,
    /// The same for a part of the logo.
    fixing_part: Option<usize>,
    /// The size that gets a colour for its outline from where is clicked next.
    picking: Option<u64>,
    /// What is held down to see a size without its fix.
    held: Option<Held>,
    /// Whether dragging draws around a part, which then gets an outline of one colour.
    lassoing: bool,
    /// The lasso whose colour is picked from the picture.
    lasso_pick: Option<usize>,
    /// The size that is being drawn on, and the corners so far.
    drawing: Option<(u64, Vec<[f32; 2]>)>,
    /// The room for one size in the window, for how close to zoom to a close-up.
    room: Vec2,
    /// Whether changes go to every size from now on, once that was ticked or unticked.
    pub every_size: Option<bool>,
    /// Something to say for a moment.
    pub message: Option<String>,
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
    /// How the sizes of a file were before a change, for Ctrl+Z: the latest last.
    history: Vec<(u64, PathBuf, Before)>,
    known: std::collections::BTreeMap<PathBuf, Before>,
    /// Sizes that files are to start with, once they are open.
    wished: std::collections::HashMap<PathBuf, Vec<crate::mail_sum::Wish>>,
    /// The sizes a mail asked for a file with more than one, which can be for different
    /// logos in it: to give each image separated from it one of them. Whether each is used.
    mail_sizes: std::collections::HashMap<PathBuf, (Vec<crate::mail_sum::Wish>, Vec<bool>)>,
    /// The group of logos that was clicked last, for Shift and a click on another to join
    /// them: a place in it, from 0 to 1 across and down the logo.
    group_pick: Option<(PathBuf, [f32; 2])>,
    /// The box that is drawn with Shift, from where it started to where the pointer is.
    boxing: Option<[Pos2; 2]>,
    /// Where the logos are on each size that was made, once that is found.
    pieces: Pieces,
    /// A logo of a file to clean up with AI, once its button was clicked: the whole logo,
    /// or one part of it.
    pub ai_wish: Option<(PathBuf, Option<usize>)>,
    /// Those that are being cleaned up.
    pub cleaning: Vec<(PathBuf, Option<usize>)>,
    /// How far each logo being cleaned up has come, as the AI tab says: what is happening
    /// and how much is done.
    pub cleaning_progress: Vec<(PathBuf, Option<usize>, String, f32)>,
}

/// Where the logos are on a size, by the picture of the size, once that is found.
/// The logos found on each picture of a size, by the picture. It is held weakly, so that
/// a new picture can't take the place of an old one in memory and get its logos.
type Pieces = std::collections::HashMap<usize, (std::sync::Weak<crate::preview::Preview>, Arc<std::sync::Mutex<Option<Vec<[usize; 4]>>>>)>;

/// What Ctrl+Z brings back of a size: its number, size, fix and whether it is as large
/// as in its file.
type Kept = (u64, Size, Fix, bool);
/// The sizes of a file, and its lassos and parts with settings of their own.
type Before = (Vec<Kept>, Extra);

impl SingleMode {
    pub fn new(ctx: &egui::Context) -> Self {
        let wake = ctx.clone();
        let (commands, events) = single_worker::start(move || wake.request_repaint());
        Self {
            commands,
            events,
            items: Vec::new(),
            selected: None,
            marked: Vec::new(),
            picked: None,
            part: None,
            wheel: None,
            notches: 0.0,
            fixing: None,
            fixing_part: None,
            picking: None,
            held: None,
            lassoing: false,
            lasso_pick: None,
            drawing: None,
            room: Vec2::splat(600.0),
            every_size: None,
            message: None,
            busy: None,
            saving: false,
            closed: None,
            shown: Shown::Bleed,
            clearing: false,
            view: WHOLE_SHEET,
            lines: Vec::new(),
            clock: 0,
            history: Vec::new(),
            known: std::collections::BTreeMap::new(),
            wished: std::collections::HashMap::new(),
            mail_sizes: std::collections::HashMap::new(),
            group_pick: None,
            boxing: None,
            pieces: Pieces::new(),
            ai_wish: None,
            cleaning: Vec::new(),
            cleaning_progress: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether this file is in the list.
    pub fn has(&self, file: &Path) -> bool {
        self.items.iter().any(|item| item.path == file)
    }

    /// Remembers how the sizes were, if they were changed since the last look.
    pub fn note_changes(&mut self) {
        for item in self.items.iter().filter(|item| !item.slots.is_empty()) {
            let now: Before = (item.slots.iter().map(|slot| (slot.number, slot.size, slot.fix, slot.original)).collect(), item.extra.clone());
            let known = self.known.entry(item.path.clone()).or_insert_with(|| now.clone());
            if *known != now {
                let before = std::mem::replace(known, now);
                self.history.push((crate::parts::undo_tick(), item.path.clone(), before));
            }
        }
        self.known.retain(|path, _| self.items.iter().any(|item| item.path == *path && !item.slots.is_empty()));
        if self.history.len() > 200 {
            self.history.drain(..50);
        }
    }

    /// When the last change that can be undone was made.
    pub fn last_change(&self) -> Option<u64> {
        self.history.last().map(|(tick, ..)| *tick)
    }

    /// Goes back to how the sizes of a file were before the last change.
    pub fn undo(&mut self) {
        while let Some((_, path, (kept, extra))) = self.history.pop() {
            let Some(at) = self.items.iter().position(|item| item.path == path && !item.slots.is_empty()) else { continue };
            let item = &mut self.items[at];
            item.extra.clone_from(&extra);
            let mut slots = Vec::new();
            for &(number, size, fix, original) in &kept {
                let mut slot = match item.slots.iter().position(|slot| slot.number == number) {
                    Some(at) => item.slots.remove(at),
                    None => Slot::new(number, size, fix),
                };
                (slot.size, slot.fix, slot.original) = (size, fix, original);
                slots.push(slot);
            }
            item.slots = slots;
            self.known.insert(path.clone(), (kept, extra));
            if self.picked.is_some_and(|picked| !self.items[at].slots.iter().any(|slot| slot.number == picked)) {
                self.picked = self.items[at].slots.first().map(|slot| slot.number);
            }
            if self.selected.as_ref() != Some(&path) {
                self.select(path);
            }
            return;
        }
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    /// Puts files that were made of `source` right below it.
    pub fn put_after(&mut self, files: &[PathBuf], source: &Path) {
        crate::parts::put_after(&mut self.items, files, source, |item| &item.path);
    }

    /// The sizes a mail asked for this file, by name, and whether an image separated from it
    /// has each one already.
    pub fn mail_sizes(&self, file: &Path) -> Vec<(String, bool)> {
        let Some((wishes, used)) = self.mail_sizes.get(file) else { return Vec::new() };
        wishes.iter().zip(used).map(|(wish, used)| (wish.name(), *used)).collect()
    }

    /// An image separated from `from` gets that one of its sizes from the mail, alone, once
    /// it is open.
    pub fn separated_in_size(&mut self, from: &Path, file: &Path, at: usize) {
        let Some((wishes, used)) = self.mail_sizes.get_mut(from) else { return };
        let Some(wish) = wishes.get(at) else { return };
        used[at] = true;
        self.wished.insert(file.to_owned(), vec![*wish]);
        if let Some(item) = self.items.iter_mut().find(|item| item.path == file) {
            item.slots.clear();
        }
    }

    /// Adds files with the sizes a mail asked for each. Those without any get the usual ones.
    pub fn add_in_sizes(&mut self, files: Vec<(PathBuf, Vec<crate::mail_sum::Wish>)>) {
        for (file, wishes) in &files {
            // What an earlier mail asked for is over.
            self.wished.remove(file);
            self.mail_sizes.remove(file);
            if wishes.is_empty() {
                continue;
            }
            self.wished.insert(file.clone(), wishes.clone());
            if wishes.len() > 1 {
                self.mail_sizes.insert(file.clone(), (wishes.clone(), vec![false; wishes.len()]));
            }
            // One that is open already starts again in these sizes.
            if let Some(item) = self.items.iter_mut().find(|item| item.path == *file) {
                item.slots.clear();
            }
        }
        self.add(files.into_iter().map(|(file, _)| file).collect());
    }

    pub fn add(&mut self, files: Vec<PathBuf>) {
        self.clearing = false;
        for path in files.iter().cloned() {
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
        // The first new one is shown.
        let new = put_last(&mut self.items, &files, |item| &item.path);
        let first = || self.items.iter().find(|item| !item.is_broken()).map(|item| item.path.clone());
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
                // Only the logo on screen needs the graphics card.
                item.photo.iter_mut().for_each(Picture::leave_screen);
                let made = item.slots.iter_mut().filter_map(|slot| slot.made.as_mut());
                made.for_each(|outcome| outcome.after.leave_screen());
            }
        }
        self.selected = Some(path);
        self.view = WHOLE_SHEET;
        self.lines.clear();
        self.let_go();
    }

    /// Stops changing the size that was clicked.
    fn let_go(&mut self) {
        (self.picked, self.wheel, self.picking, self.fixing, self.fixing_part) = (None, None, None, None, None);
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
        let trim = settings.saving.single.trim;
        for item in &mut self.items {
            // Smaller sizes get bleed that looks like that of the largest.
            let largest = item.source.as_ref().and_then(|source| largest_of(source, item.slots.iter().map(|slot| slot.size)));
            // Parts of another size are other parts.
            let of = largest.map(|size| (size, trim));
            if item.parts_of != of {
                item.extra.parts.clear();
                item.parts_of = of;
            }
            let extra = item.extra.key();
            let ring = crate::ring::of(&item.path);
            for slot in &mut item.slots {
                (slot.like, slot.extra, slot.ring) = (largest, extra, ring);
            }
        }
        for slot in self.items.iter_mut().flat_map(|item| &mut item.slots) {
            slot.swap(trim);
        }
        // The sizes of the logo on screen, and then what the others look like.
        let on_screen = self.place().filter(|&at| !self.items[at].is_broken());
        let waits = |item: &Item| item.slots.is_empty() && !item.is_broken();
        let to_make = on_screen.and_then(|at| {
            let item = &self.items[at];
            let (file, source) = (item.path.clone(), item.source.clone()?);
            if let Some(slot) = item.slots.iter().find(|slot| !slot.ready(trim)) {
                let extra = Arc::new(if slot.back { Extra::default() } else { item.extra.clone() });
                return Some((at, Command::Make { file, number: slot.number, source, choices: slot.choices(trim), extra }));
            }
            // Then whatever its buttons are waiting for.
            let unknown = |slot: &&Slot| slot.fix.solid.is_some_and(|solid| solid.colour.is_none()) && slot.outline.is_none();
            if let Some(slot) = item.slots.iter().find(unknown) {
                return Some((at, Command::Outline { file, number: slot.number, source, choices: slot.choices(trim) }));
            }
            if let Some(slot) = item.slots.iter().find(|slot| Some(slot.number) == self.fixing) {
                return Some((at, Command::AutoFix { file, number: slot.number, source, choices: slot.choices(trim) }));
            }
            if let Some(part) = self.fixing_part
                && let Some(largest) = largest_slot(&item.slots)
            {
                return Some((at, Command::AutoFixPart { file, part, source, choices: largest.choices(trim) }));
            }
            // The worst spots, once they are shown.
            let largest = largest_slot(&item.slots)?;
            let known = item.bad == Some((largest.size, trim));
            (settings.bad.single && !known).then(|| (at, Command::FindBad { file, source, choices: largest.choices(trim) }))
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
                let trim = settings.saving.single.trim;
                if let Some(item) = self.items.iter_mut().find(|item| item.path == path) {
                    if item.slots.is_empty() {
                        let sizes = match self.wished.remove(&path) {
                            Some(wishes) => wishes
                                .iter()
                                .enumerate()
                                .map(|(at, wish)| {
                                    let bleed = settings.new_logos.sizes[at.min(settings.new_logos.sizes.len() - 1)].bleed;
                                    source.fitting(wish.width, wish.height, bleed, trim)
                                })
                                .collect(),
                            None => source.first_sizes(&settings.new_logos, trim),
                        };
                        for size in sizes {
                            self.clock += 1;
                            item.slots.push(Slot::new(self.clock, size, Fix::nothing(0)));
                        }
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
                            Ok(made) => slot.set_made(made),
                            Err(why) => slot.failed = Some((slot.choices(settings.saving.single.trim), why)),
                        }
                    }
                }
                self.make_room();
                return;
            }
            Event::AutoFix(path, number, new) => {
                self.busy = None;
                if self.fixing.take() == Some(number)
                    && let Some(item) = self.items.iter_mut().find(|item| item.path == path)
                    && let Some(slot) = item.slots.iter_mut().find(|slot| slot.number == number)
                {
                    match new {
                        None => self.message = Some("This logo has no streaks in its bleed".into()),
                        Some(fix) if fix == Fix::nothing(0) => self.message = Some("No setting makes this bleed better".into()),
                        Some(fix) if fix == slot.fix => {
                            self.message = Some("These are already the best settings for this logo".into());
                        }
                        Some(fix) => {
                            (slot.found, slot.fix) = (Some((fix, slot.fix)), fix);
                            if self.every_size.unwrap_or(settings.every_size) {
                                same_for_every_size(&mut item.slots, number);
                            }
                            if settings.saving.single.bleed {
                                item.status.save_again();
                            }
                        }
                    }
                }
                return;
            }
            Event::AutoFixPart(path, part, new) => {
                self.busy = None;
                if self.fixing_part.take() == Some(part)
                    && let Some(item) = self.items.iter_mut().find(|item| item.path == path)
                {
                    let now = item.extra.parts.iter().find(|fix| fix.logo == part).copied();
                    match new {
                        None => self.message = Some("This part has no streaks in its bleed".into()),
                        Some(fix) if fix == Fix::nothing(part) => self.message = Some("No setting makes this bleed better".into()),
                        Some(fix) if Some(fix) == now => self.message = Some("These are already the best settings for this part".into()),
                        Some(fix) => {
                            item.extra.parts.retain(|own| own.logo != part);
                            item.extra.parts.push(fix);
                            item.extra.parts.sort_by_key(|fix| fix.logo);
                            if settings.saving.single.bleed {
                                item.status.save_again();
                            }
                        }
                    }
                }
                return;
            }
            Event::Bad(path, size, suspects, thumb, logo) => {
                self.busy = None;
                if let Some(item) = self.items.iter_mut().find(|item| item.path == path) {
                    item.bad = Some((size, settings.saving.single.trim));
                    item.found = Some((suspects, thumb, logo));
                }
                return;
            }
            Event::Outline(path, number, colour) => {
                self.busy = None;
                if let Some(item) = self.items.iter_mut().find(|item| item.path == path)
                    && let Some(slot) = item.slots.iter_mut().find(|slot| slot.number == number)
                {
                    slot.outline = Some(colour);
                }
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
            item.slots.iter_mut().for_each(|slot| slot.outline = None);
        }
        self.let_go();
    }

    /// The file on the screen, if it can be used.
    pub fn usable(&self) -> Option<&Path> {
        self.place().map(|at| &self.items[at]).filter(|item| !item.is_broken()).map(|item| &*item.path)
    }

    /// Opens a file again after something was taken out of it.
    pub fn reopen(&mut self, ctx: &egui::Context, file: &Path, settings: &Settings) {
        let Some(at) = self.items.iter().position(|item| item.path == file) else { return };
        if self.busy.take().is_some() {
            // It can be about how it was before.
            let wake = ctx.clone();
            (self.commands, self.events) = single_worker::start(move || wake.request_repaint());
        }
        let trim = settings.saving.single.trim;
        let item = &mut self.items[at];
        // Sizes that nobody chose are found again.
        let first = item.source.as_ref().map(|source| source.first_sizes(&settings.new_logos, trim));
        if first.is_some_and(|first| item.slots.iter().map(|slot| slot.size).eq(first)) && item.slots.iter().all(|slot| !slot.is_fixed()) {
            item.slots.clear();
        }
        item.close();
        for slot in &mut item.slots {
            (slot.outline, slot.found, slot.failed, slot.back) = (None, None, None, false);
        }
        item.bad = None;
        (item.progress, item.thumb) = (None, None);
        item.status = Status::Waiting;
        if self.selected.as_deref() == Some(file) {
            self.let_go();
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
            sizes: item.slots.iter().map(|s| (s.size, s.fix, s.made.as_ref().map(|outcome| outcome.made.clone()))).collect(),
            new: settings.new_logos,
            extra: Arc::new(item.extra.clone()),
        });
        let files = files.collect();
        self.saving = true;
        let _ = self.commands.send(Command::Save { files, saving: settings.saving.for_mode(1) });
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

    /// How many files there are, and how they are.
    pub fn statuses(&self) -> impl Iterator<Item = &Status> {
        self.items.iter().map(|item| &item.status)
    }

    pub fn clear_all(&mut self) {
        self.items.clear();
        (self.selected, self.clearing, self.view) = (None, false, WHOLE_SHEET);
        self.closed = None;
    }

    pub fn clear_saved(&mut self) {
        self.take_off(|item| matches!(item.status, Status::Saved(_)));
    }

    /// Adds files from the other list, without showing them instead of the one on screen.
    pub fn add_quietly(&mut self, files: Vec<PathBuf>) {
        let (selected, marked) = (self.selected.clone(), self.marked.clone());
        self.add(files);
        if let Some(path) = selected {
            self.select(path);
            self.marked = marked;
        }
    }

    /// What is saved, and how.
    pub fn footer<'a>(&'a self, settings: &'a mut Settings) -> Footer<'a> {
        let saved = self.items.iter().rev().find_map(|item| match &item.status {
            Status::Saved(made) => made.first().map(PathBuf::as_path),
            _ => None,
        });
        Footer {
            saving: self.saving,
            waiting: self.items.iter().filter(|item| item.status.can_save()).count(),
            output: &mut settings.saving.single,
            as_image: None,
            apart: Some((&mut settings.saving.apart_single, &mut settings.saving.apart_single_files)),
            saved: saved.or(self.closed.as_deref()),
            this: self.place().is_some_and(|at| self.items[at].status.can_save()),
            hidden: &mut settings.hide_saving[1],
            bleed: None,
            keep_vector: Some(&mut settings.saving.keep_vector_single),
            presets: Some(&mut settings.presets),
        }
    }

    /// The list of files. `shown` is whether the file on the screen is one of these.
    /// The list of logos and what to save.
    pub fn list(&mut self, ui: &mut Ui, settings: &Settings, height: f32, shown: bool) -> Option<Picked> {
        let rows = self.items.iter().map(|item| Row {
            path: &item.path,
            status: &item.status,
            progress: item.progress.as_ref(),
            chosen: shown && self.selected.as_ref() == Some(&item.path),
            ready: item.is_broken() || !item.slots.is_empty(),
            thumb: item.thumb.as_ref(),
        });
        let options = ListOptions {
            height,
            backdrop: settings.backdrop,
            mode: Mode::Single,
            saving: self.saving,
            can_save: settings.saving.single.any(),
        };
        let mut none = Vec::new();
        let marked = if shown { &mut self.marked } else { &mut none };
        list(ui, &options, marked, rows)
    }

    /// Does what was picked in the list.
    pub fn picked(&mut self, picked: Option<Picked>, settings: &Settings) -> Wishes {
        let mut wishes = Wishes::default();
        match picked {
            Some(Picked::Select(path)) => self.select(path),
            Some(Picked::Save(paths)) => self.save(settings, |item| paths.contains(&item.path) && !item.is_broken()),
            Some(Picked::Remove(paths)) => self.take_off(|item| paths.contains(&item.path)),
            Some(Picked::Move(paths, mode)) => {
                self.take_off(|item| paths.contains(&item.path));
                wishes.moved = Some((paths, mode));
            }
            Some(Picked::Background(path)) => {
                self.select(path);
                wishes.background = true;
            }
            Some(Picked::Merge(paths)) => wishes.merge = Some(paths),
            Some(Picked::Reorder(paths, before)) => crate::parts::reorder(&mut self.items, &paths, before.as_deref(), |item| &item.path),
            Some(Picked::Send(..)) | None => {}
        }
        wishes
    }

    /// Does what the buttons below the list ask. Gives true when the settings should be kept.
    pub fn pressed(&mut self, pressed: &Pressed, trim_before: bool, settings: &Settings) -> bool {
        if settings.saving.single.trim != trim_before {
            self.view = WHOLE_SHEET;
        }
        if pressed.again {
            self.save_again();
        }
        if pressed.save {
            self.save(settings, |item| item.status.can_save());
        } else if pressed.save_this
            && let Some(at) = self.place()
        {
            let file = self.items[at].path.clone();
            self.save(settings, |item| item.path == file && item.status.can_save());
        } else if let Some(preset) = pressed.preset.and_then(|at| settings.presets.get(at))
            && let Some(at) = self.place()
        {
            // Only this file, the way the preset says, and the settings stay as they are.
            let mut own = settings.clone();
            preset.apply(&mut own.saving);
            let file = self.items[at].path.clone();
            self.save(&own, |item| item.path == file && !item.is_broken());
        }
        pressed.changed
    }

    /// The sizes of the logo on screen. Gives true when the settings should be kept.
    pub fn controls(&mut self, ui: &mut Ui, settings: &mut Settings) -> bool {
        let before = (settings.divided, settings.new_logos, settings.last_size_original);
        ui.add_enabled_ui(!self.saving, |ui| {
            scroll_controls(ui, |ui| self.all_controls(ui, settings));
        });
        (settings.divided, settings.new_logos, settings.last_size_original) != before
    }

    fn all_controls(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let trim = settings.saving.single.trim;
        let Some(at) = self.place() else { return };
        let item = &mut self.items[at];
        let Some(source) = item.source.clone() else { return };
        let count = item.slots.len();
        let (mut remove, mut changed) = (None, false);
        let about = "When the other sizes are removed, the one that is left becomes as large as the logo is in its file";
        tick(ui, &mut settings.last_size_original, "Last size left keeps original size").on_hover_text(about);
        ui.add_space(8.0);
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
        if let Some(number) = remove {
            item.slots.remove(number);
            if let [last] = &mut item.slots[..]
                && settings.last_size_original
                && !last.original
            {
                (last.kept, last.original) = (Some(last.size), true);
            }
            (changed, self.view) = (true, WHOLE_SHEET);
            self.lines.clear();
        }
        if count < MOST && remove.is_none() {
            let name = ["Add second size", "Add third size", "Add fourth size"][count.clamp(1, 3) - 1];
            if ui.add_sized([ui.available_width(), 34.0], Button::new(name)).clicked() {
                self.clock += 1;
                let last = item.slots.last();
                let size = source.new_size(&settings.new_logos, count, last.map(|slot| slot.size), trim);
                let fix = last.map_or(Fix::nothing(0), |slot| slot.fix);
                item.slots.push(Slot::new(self.clock, size, fix));
                (changed, self.view) = (true, WHOLE_SHEET);
                self.lines.clear();
            }
        }
        if changed {
            item.status.save_again();
        }
        ui.add_space(6.0);
        let mut new = settings.new_logos;
        new.count = item.slots.len().max(1);
        for (new, slot) in new.sizes.iter_mut().zip(&item.slots) {
            *new = NewSize { fixed: true, tall: slot.size.tall, cm: slot.size.cm, bleed: slot.size.bleed };
        }
        let button = Button::new("Use these sizes for new logos");
        let size = [ui.available_width(), 30.0];
        let button = ui.add_enabled_ui(new != settings.new_logos, |ui| ui.add_sized(size, button)).inner;
        let button = button.on_hover_text("Every logo you add from now on starts with these sizes and bleeds. Also in the settings");
        if button.on_disabled_hover_text("New logos already start with these").clicked() {
            settings.new_logos = new;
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
        let (mut canvas, below) = Canvas::board(ui);
        // Dragging draws around a part instead of moving the view, and with Shift a box
        // around logos to join.
        let joining = settings.saving.apart_single && self.shown == Shown::Bleed && !self.lassoing;
        if !joining || !ui.input(|i| i.modifiers.shift) {
            self.boxing = None;
        }
        canvas.drags = !self.lassoing && !(joining && (ui.input(|i| i.modifiers.shift) || self.boxing.is_some()));
        // Only worth showing when it takes a while.
        let busy = self.busy.is_some_and(|since| since.elapsed() > Duration::from_millis(300));
        if self.busy.is_some() && !busy {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        let on_screen = self.place();
        let waiting = on_screen.is_some_and(|at| {
            let item = &self.items[at];
            item.slots.is_empty() || item.slots.iter().any(|slot| !slot.ready(settings.saving.single.trim))
        });
        let saying = match (self.picking, self.picked, self.wheel) {
            (Some(_), ..) => PICK_A_COLOUR.to_owned(),
            (None, Some(_), _) if self.lassoing => lasso::HINT.into(),
            (None, Some(_), Some(tool)) => format!("Scroll to change {}, Escape when done", tool.name()),
            (None, None, _) if joining && on_screen.is_some() => {
                "Click a part to fix its bleed. Shift and click, or Shift and drag a box, to put logos in one group".into()
            }
            (None, None, _) if self.shown == Shown::Bleed && on_screen.is_some() => {
                "Click a part of the logo to fix the bleed of that part, or beside it for the whole logo".into()
            }
            _ => String::new(),
        };
        status_line(ui, below, |ui| {
            if busy && waiting {
                ui.add(egui::Spinner::new().size(14.0));
                ui.label(RichText::new("Adding bleed…").weak());
            } else {
                ui.add(Label::new(RichText::new(saying).weak()).truncate());
            }
        });
        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if escape && self.picking.take().is_none() && !std::mem::take(&mut self.lassoing) {
            (self.picked, self.wheel) = (None, None);
        }
        // Without a size to fix there is no button for it.
        if self.picked.is_none() || self.shown != Shown::Bleed {
            (self.lassoing, self.drawing) = (false, None);
        }
        if !self.lassoing {
            self.lasso_pick = None;
        }
        if self.saving {
            self.let_go();
        }
        let shown = match () {
            () if self.picking.is_some() => Shown::Original,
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
        let use_wheel = self.wheel.is_none() || self.picked.is_none();
        let spot = canvas.part(below_name(spaces[active])).look(ui, &mut view, around.size(), closest, use_wheel);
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
        // Where each logo is: its size, its part of the window, and where it is in that.
        let mut places = Vec::new();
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
            let pixels = ui.ctx().pixels_per_point();
            let [left, top, right, bottom] = outcome.made.logo.map(|v| v as f32);
            let room = slot.size.bleed / 25.4 * DPI as f32;
            let corners = [vec2(left - room, top - room), vec2(right + room, bottom + room)];
            let area = Rect::from_points(&corners.map(|corner| place.in_window(corner, pixels)));
            places.push((slot.number, strip, area, place, outcome.made.logo));
            if divided {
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
        let pixels = ui.ctx().pixels_per_point();
        self.room = below_name(strips[0].intersect(spaces[0])).size();
        if shown == Shown::Bleed {
            for (_, strip, _, place, logo) in &places {
                let painter = ui.painter().with_clip_rect(*strip);
                for lasso in &item.extra.lassos {
                    lasso::draw(ui, &painter, &in_window(&lasso.points, place, *logo, pixels), self.lassoing);
                }
                if let Some((_, points)) = &self.drawing {
                    lasso::draw_unfinished(ui, &painter, in_window(points, place, *logo, pixels));
                }
            }
        }
        if divided {
            for strip in &strips[1..] {
                draw_line(ui, strip.left(), canvas.space);
            }
        }
        // The line has its own cursor.
        let on_line = divided && pointer.is_some_and(|pointer| strips[1..].iter().any(|s| (s.left() - pointer.x).abs() < GRIP));
        if on_line {
            return;
        }
        let over = pointer.and_then(|pointer| places.iter().find(|(_, strip, area, ..)| strip.intersect(*area).contains(pointer)));
        let clicked = if canvas.response.clicked() { canvas.response.interact_pointer_pos() } else { None };
        if let Some(number) = self.picking {
            if let Some(pointer) = clicked
                && let Some((.., place, logo)) = places.iter().find(|(_, strip, ..)| strip.contains(pointer))
            {
                // The colour of the pixel in the file that is there.
                let at = place.on_sheet(pointer, ui.ctx().pixels_per_point());
                let [left, top, right, _] = source.logo.map(|v| v as f32);
                let times = (right - left) / (logo[2] - logo[0]) as f32;
                let own = vec2(left, top) + (at - vec2(logo[0] as f32, logo[1] as f32)) * times;
                let sheet = source.preview.sheet();
                let inside = own.x >= 0.0 && own.y >= 0.0 && own.x < sheet.width as f32 && own.y < sheet.height as f32;
                if inside
                    && let Some(colour) = plain_colour(sheet.visible(own.y as usize * sheet.width + own.x as usize))
                    && let Some(slot) = item.slots.iter_mut().find(|slot| slot.number == number)
                {
                    slot.fix.solid = slot.fix.solid.map(|solid| Solid { colour: Some(colour), ..solid });
                    self.picking = None;
                    if settings.saving.single.bleed {
                        item.status.save_again();
                    }
                }
            }
            return canvas.show_cursor(CursorIcon::Crosshair);
        }
        if shown != Shown::Bleed || self.saving {
            return canvas.show_cursor(CursorIcon::Grab);
        }
        let over = over.map(|(number, ..)| *number);
        let mut joined_now = false;
        if joining {
            let mut pick = self.group_pick.take().filter(|(file, _)| *file == item.path).map(|(_, at)| at);
            let groups = Groups { places: &places, slots: &item.slots, pixels };
            joined_now = groups.join(ui, &canvas, &mut item.extra, &mut self.pieces, &mut pick, &mut self.boxing);
            self.group_pick = pick.map(|at| (item.path.clone(), at));
            if joined_now && settings.saving.single.bleed {
                item.status.save_again();
            }
        }
        if self.lassoing {
            let response = &canvas.response;
            let under = |at: Pos2| places.iter().find(|(_, strip, ..)| strip.contains(at));
            let at = response.interact_pointer_pos().or(pointer);
            if response.drag_started()
                && !canvas.is_moving(ui)
                && let Some(at) = at
                && let Some((number, _, _, place, logo)) = under(at)
            {
                self.drawing = Some((*number, vec![on_logo(at, place, *logo, pixels)]));
            }
            if let Some((number, points)) = &mut self.drawing
                && response.dragged()
                && let Some(at) = at
                && let Some((.., place, logo)) = places.iter().find(|(other, ..)| other == number)
            {
                // Only corners that are far enough apart on the screen.
                let last = in_window(&points[points.len() - 1..], place, *logo, pixels)[0];
                if last.distance(at) >= 3.0 {
                    points.push(on_logo(at, place, *logo, pixels));
                }
            }
            if !response.dragged()
                && let Some((_, points)) = self.drawing.take()
            {
                let [left, top, right, bottom] = Lasso::around(&points);
                if points.len() >= 3 && (right - left) * (bottom - top) > 1e-5 {
                    let colour = source.edge_colour(&points);
                    item.extra.lassos.push(new_lasso(points, colour, Vec::new()));
                    if settings.saving.single.bleed {
                        item.status.save_again();
                    }
                }
            }
            if !self.saving && self.drawing.is_none() {
                // A colour clicked on any size, for a lasso that waits for one: that of the
                // pixel in the file that is there.
                let colour_at = |pointer: Pos2| {
                    let (.., place, logo) = places.iter().find(|(_, strip, ..)| strip.contains(pointer))?;
                    let at = place.on_sheet(pointer, pixels);
                    let [left, top, right, _] = source.logo.map(|v| v as f32);
                    let times = (right - left) / (logo[2] - logo[0]).max(1) as f32;
                    let own = vec2(left, top) + (at - vec2(logo[0] as f32, logo[1] as f32)) * times;
                    let sheet = source.preview.sheet();
                    let inside = own.x >= 0.0 && own.y >= 0.0 && own.x < sheet.width as f32 && own.y < sheet.height as f32;
                    inside.then(|| plain_colour(sheet.visible(own.y as usize * sheet.width + own.x as usize))).flatten()
                };
                let mut changed = lasso::pick_colour(ui, &mut self.lasso_pick, &mut item.extra.lassos, clicked.map(colour_at));
                // The settings of each, beside it on the size that is being fixed.
                let place = places.iter().find(|(number, ..)| Some(*number) == self.picked).or(places.first());
                if let Some((_, strip, _, place, logo)) = place {
                    changed |= lasso::settings(
                        ui,
                        "single",
                        canvas.space.intersect(*strip),
                        &mut item.extra.lassos,
                        &mut self.lasso_pick,
                        |lasso| in_window(&lasso.points, place, *logo, pixels),
                        |lasso| source.edge_colour(&lasso.points),
                    );
                }
                if changed && settings.saving.single.bleed {
                    item.status.save_again();
                }
            }
        }
        if clicked.is_some() && !joined_now && (over.is_some() || !self.lassoing) {
            // A part of a logo that has more than one, or else the whole logo.
            let part = clicked.filter(|_| !self.lassoing).and_then(|pointer| part_at(&item.slots, &places, pointer, pixels));
            (self.picked, self.wheel, self.part) = (over, None, part.map(|(_, large)| large));
        }
        let hovered = pointer.filter(|_| !self.lassoing).and_then(|pointer| part_at(&item.slots, &places, pointer, pixels));
        canvas.show_cursor(match () {
            () if self.lassoing => CursorIcon::Crosshair,
            () if over.is_some() => CursorIcon::PointingHand,
            () => CursorIcon::Grab,
        });
        let [chosen, pointed_at] = look::on_backdrop(ui, settings.backdrop);
        for (number, strip, area, place, _) in &places {
            let painter = ui.painter().with_clip_rect(*strip);
            if Some(*number) == self.picked && self.part.is_none() {
                look::corners(&painter, area.expand(6.0), 12.0, Stroke::new(2.0, chosen));
            } else if Some(*number) == over && hovered.is_none() {
                look::corners(&painter, area.expand(6.0), 12.0, Stroke::new(1.5, pointed_at));
            }
            // The part that was clicked, on every size, and the one under the pointer.
            let made = item.slots.iter().find(|slot| slot.number == *number).and_then(|slot| slot.made.as_ref());
            let Some(made) = made.map(|outcome| &outcome.made) else { continue };
            let boxes = |large: usize| {
                let own = made.to_largest.iter().enumerate().filter(move |(_, to)| **to == Some(large));
                own.map(|(logo, _)| {
                    let [left, top, right, bottom] = made.logos.area(logo).map(|v| v as f32);
                    Rect::from_min_max(place.in_window(vec2(left, top), pixels), place.in_window(vec2(right, bottom), pixels))
                })
            };
            if let Some(part) = self.part {
                for around in boxes(part) {
                    look::corners(&painter, around.expand(4.0), 10.0, Stroke::new(2.0, chosen));
                }
            }
            if let Some((hovered_on, large)) = hovered
                && hovered_on == *number
                && Some(large) != self.part
            {
                for around in boxes(large) {
                    look::corners(&painter, around.expand(4.0), 10.0, Stroke::new(1.5, pointed_at));
                }
            }
        }
        self.change_fix(ui, &canvas, settings, over);
    }

    /// The bar with what can be done for the size that was clicked, and the keys for that.
    fn change_fix(&mut self, ui: &mut Ui, canvas: &Canvas, settings: &Settings, over: Option<u64>) {
        if self.picked.is_none() {
            self.part = None;
        }
        if let Some(part) = self.part {
            return self.change_part(ui, canvas, settings, part);
        }
        let Some(at) = self.place() else { return };
        let item = &mut self.items[at];
        let Some(number) = over.or(self.picked) else { return };
        // Keys work on the size under the pointer, and give it the mouse wheel.
        let mut switch = None;
        let solid = item.slots.iter().any(|slot| slot.number == number && slot.fix.solid.is_some());
        if let Some(tool) = Tool::ALL.into_iter().find(|tool| canvas.pressed(ui, tool.key(settings))) {
            if solid {
                (self.picked, self.message) = (Some(number), Some(SOLID_IS_ON.into()));
            } else {
                let again = self.picked == Some(number) && self.wheel == Some(tool);
                switch = Some((tool, !again));
                (self.picked, self.wheel, self.notches) = (Some(number), (!again).then_some(tool), 0.0);
            }
        }
        let mut auto = canvas.pressed(ui, settings.auto);
        let mut hold = canvas.pressed(ui, settings.before).then_some(Held::Key);
        if auto || hold.is_some() {
            self.picked = Some(number);
        }
        let Some(picked) = self.picked else { return };
        let (sizes, mut every) = (item.slots.len(), self.every_size.unwrap_or(settings.every_size));
        let Some(slot) = item.slots.iter_mut().find(|slot| slot.number == picked) else {
            self.picked = None;
            return;
        };
        let before = slot.fix;
        let mut after = before;
        if let Some((tool, on)) = switch
            && tool.is_on(&after) != on
        {
            tool.switch(&mut after, on);
        }
        if let Some(tool) = self.wheel {
            self.notches += canvas.notches(ui);
            tool.turn(&mut after, &mut self.notches);
        }
        let (fixing, mut pick) = (self.fixing == Some(picked), false);
        let cleaning = self.cleaning.iter().any(|(file, _)| *file == item.path);
        let mut clean = false;
        let after = canvas.bar(ui, |ui| {
            ui.horizontal(|ui| {
                let name = |ui: &mut Ui, key: Hold| {
                    if matches!(key, Hold::Key(_)) {
                        ui.label(RichText::new(key.name()).weak());
                    }
                };
                auto |= auto_button(ui, fixing, slot.is_found(), after.solid.is_some(), settings);
                name(ui, settings.auto);
                ui.add_space(8.0);
                if before_button(ui, "Hold for before", slot.is_fixed(), slot.back, settings) {
                    hold = Some(Held::Button);
                }
                name(ui, settings.before);
                ui.add_space(8.0);
                clean = ai_button(ui, cleaning, "Cleans up the logo with AI and takes away its background, in a new copy of the file. Costs about 0,50 to 1,30 kr");
            });
            cleaning_bar(ui, &self.cleaning_progress, &item.path, None);
            ui.add_space(4.0);
            let after = fix_controls(ui, after, settings, self.wheel, None, slot.outline, &mut pick, Some(&mut self.lassoing));
            if sizes > 1 {
                ui.add_space(4.0);
                tick(ui, &mut every, "Change the bleed of every size").on_hover_text("What is changed here is done to the other sizes too");
            }
            after
        });
        if every != self.every_size.unwrap_or(settings.every_size) {
            self.every_size = Some(every);
        }
        if clean {
            self.ai_wish = Some((item.path.clone(), None));
        }
        self.wheel = self.wheel.filter(|tool| tool.is_on(&after) && after.solid.is_none());
        if pick {
            self.picking = Some(picked);
        }
        slot.fix = after;
        if auto && after.solid.is_some() {
            self.message = Some(SOLID_IS_ON.into());
        } else if auto && slot.is_found() {
            slot.fix = slot.found.take().map_or(after, |(_, undone)| undone);
        } else if auto {
            self.fixing = Some(picked);
        }
        match hold {
            Some(_) if !slot.is_fixed() => self.message = Some(NOT_FIXED.into()),
            Some(held) if self.held.is_none() => (self.held, slot.back) = (Some(held), true),
            _ => {}
        }
        let changed = slot.fix != before;
        // While it is ticked, every size has the settings of this one, also those it had
        // before it was ticked.
        if every && sizes > 1 {
            same_for_every_size(&mut item.slots, picked);
        }
        if changed {
            if settings.saving.single.bleed {
                item.status.save_again();
            }
            ui.ctx().request_repaint();
        }
    }

    /// The bar for one part of the logo, which gets settings of its own at every size,
    /// counted in pixels of the largest size like those of the whole logo.
    fn change_part(&mut self, ui: &mut Ui, canvas: &Canvas, settings: &Settings, part: usize) {
        let Some(at) = self.place() else { return };
        let item = &mut self.items[at];
        let Some(largest) = largest_slot(&item.slots) else { return };
        let whole = Fix { logo: part, lasso: 0, ..largest.fix };
        let before = item.extra.parts.iter().find(|fix| fix.logo == part).copied().unwrap_or(whole);
        let mut after = before;
        if let Some(tool) = Tool::ALL.into_iter().find(|tool| canvas.pressed(ui, tool.key(settings))) {
            if after.solid.is_some() {
                self.message = Some(SOLID_IS_ON.into());
            } else {
                let again = self.wheel == Some(tool);
                if tool.is_on(&after) == again {
                    tool.switch(&mut after, !again);
                }
                (self.wheel, self.notches) = ((!again).then_some(tool), 0.0);
            }
        }
        if let Some(tool) = self.wheel {
            self.notches += canvas.notches(ui);
            tool.turn(&mut after, &mut self.notches);
        }
        let (mut pick, mut same) = (false, false);
        let own = before != whole;
        let fixing = self.fixing_part == Some(part);
        let mut auto = canvas.pressed(ui, settings.auto);
        let cleaning = self.cleaning.iter().any(|(file, _)| *file == item.path);
        let mut clean = false;
        let after = canvas.bar(ui, |ui| {
            ui.horizontal(|ui| {
                let count = item.slots.iter().find_map(|slot| slot.made.as_ref()).map_or(0, |outcome| outcome.made.logos.count());
                ui.label(RichText::new(format!("Part {} of {count}, at every size", part + 1)).weak());
                ui.add_space(8.0);
                auto |= auto_button(ui, fixing, false, after.solid.is_some(), settings);
                ui.add_space(4.0);
                let about = "Takes away what is set for this part, so that it gets the settings of the whole logo again";
                same = ui.add_enabled(own, Button::new("Same as the whole logo")).on_hover_text(about).clicked();
                ui.add_space(4.0);
                let about = "Cleans up this part with AI, takes away its background and puts it back where it was, in a new copy of the file. Costs about 0,50 to 1,30 kr";
                clean = ai_button(ui, cleaning, about);
            });
            cleaning_bar(ui, &self.cleaning_progress, &item.path, Some(part));
            ui.add_space(4.0);
            fix_controls(ui, after, settings, self.wheel, None, None, &mut pick, None)
        });
        if pick {
            self.message = Some("Pick the colour of an outline on the whole logo, beside the parts".into());
        }
        if clean {
            self.ai_wish = Some((item.path.clone(), Some(part)));
        }
        if auto {
            match after.solid.is_some() {
                true => self.message = Some(SOLID_IS_ON.into()),
                false => self.fixing_part = Some(part),
            }
        }
        self.wheel = self.wheel.filter(|tool| tool.is_on(&after) && after.solid.is_none());
        let now = if same { whole } else { Fix { logo: part, lasso: 0, ..after } };
        if now == before {
            return;
        }
        item.extra.parts.retain(|fix| fix.logo != part);
        // The same as the whole logo is no setting of its own.
        if now != whole {
            item.extra.parts.push(now);
        }
        item.extra.parts.sort_by_key(|fix| fix.logo);
        if settings.saving.single.bleed {
            item.status.save_again();
        }
        ui.ctx().request_repaint();
    }

    /// What cuts a logo out of a file, or one part of it, to be cleaned up with AI. That
    /// takes a while, so it is for another thread.
    pub fn cut_for_ai(&self, file: &Path, part: Option<usize>) -> Result<impl FnOnce() -> Result<(crate::part_ai::Job, crate::gemini::Size), String> + Send + use<>, String> {
        let item = self.items.iter().find(|item| item.path == file).ok_or("This file is no longer in the list")?;
        let source = item.source.clone().ok_or("This file isn't open yet")?;
        let largest = largest_slot(&item.slots).and_then(|slot| slot.made.as_ref()).ok_or("Wait until the logo is made")?;
        let (file, logos, logo) = (file.to_owned(), largest.made.logos.clone(), largest.made.logo);
        Ok(move || crate::part_ai::cut(&file, source, &logos, logo, part))
    }

    /// Puts a new file in the place of another, with the same sizes. Parts with settings of
    /// their own start again, as the new file can have other parts.
    pub fn swap_file(&mut self, ctx: &egui::Context, old: &Path, new: PathBuf, settings: &Settings) {
        let Some(item) = self.items.iter_mut().find(|item| item.path == old) else { return };
        item.path = new.clone();
        item.extra.parts.clear();
        for slot in &mut item.slots {
            slot.original = false;
            slot.found = None;
        }
        let path = |path: &mut PathBuf| {
            if path == old {
                *path = new.clone();
            }
        };
        self.selected.iter_mut().for_each(path);
        self.marked.iter_mut().for_each(path);
        self.reopen(ctx, &new, settings);
        if self.selected.as_deref() == Some(&*new) {
            self.part = None;
        }
    }

    /// Goes back to how it is now once this is let go.
    pub fn stop_looking_back(&mut self, ui: &Ui, settings: &Settings) {
        if self.held.take_if(|held| !held.is_held(ui, settings)).is_some() {
            self.items.iter_mut().flat_map(|item| &mut item.slots).for_each(|slot| slot.back = false);
        }
    }
}

/// The sizes on screen, to join their logos into groups.
struct Groups<'a> {
    places: &'a [(u64, Rect, Rect, Spot, [usize; 4])],
    slots: &'a [Slot],
    pixels: f32,
}

impl Groups<'_> {
    /// Draws the groups the logos are saved in. Shift and a click joins the group that
    /// was clicked before with this one, or splits a joined one again. Shift and dragging
    /// joins all the logos in the box. Whether something was joined or split.
    fn join(&self, ui: &Ui, canvas: &Canvas, extra: &mut Extra, pieces: &mut Pieces, pick: &mut Option<[f32; 2]>, boxing: &mut Option<[Pos2; 2]>) -> bool {
        let pixels = self.pixels;
        // Each size whose logos were found: where it is, and its groups.
        let mut found_on = Vec::new();
        for &(number, strip, _, place, logo) in self.places {
            let Some(outcome) = self.slots.iter().find(|slot| slot.number == number).and_then(|slot| slot.made.as_ref()) else { continue };
            let preview = outcome.made.after.clone();
            let key = Arc::as_ptr(&preview) as usize;
            if pieces.get(&key).is_some_and(|(of, _)| of.strong_count() == 0) {
                pieces.remove(&key);
            }
            let (_, found) = pieces.entry(key).or_insert_with(|| {
                let found = Arc::new(std::sync::Mutex::new(None));
                let weak = Arc::downgrade(&preview);
                let (keep, ctx) = (found.clone(), ui.ctx().clone());
                std::thread::spawn(move || {
                    let pieces = worker::pieces_of(preview.sheet());
                    *keep.lock().unwrap_or_else(|broken| broken.into_inner()) = Some(pieces);
                    ctx.request_repaint();
                });
                (weak, found)
            });
            let Some(found) = found.lock().unwrap_or_else(|broken| broken.into_inner()).clone() else { continue };
            found_on.push((strip, place, logo, found));
        }
        // Every size is grouped as the smallest one is, as when saved.
        let wide = |[left, _, right, _]: [usize; 4]| right.saturating_sub(left);
        let smallest = found_on.iter().min_by_key(|(_, _, logo, _)| wide(*logo)).map(|(_, _, logo, found)| (worker::join_pieces(found.clone(), &extra.joins_on(*logo)), *logo));
        let sizes: Vec<_> = found_on
            .into_iter()
            .map(|(strip, place, logo, found)| {
                let groups = match &smallest {
                    Some((like, like_logo)) if *like_logo != logo => worker::groups_like(found, logo, like, *like_logo),
                    _ => worker::join_pieces(found, &extra.joins_on(logo)),
                };
                (strip, place, logo, groups)
            })
            .collect();
        // Only those of the files on screen are kept.
        if pieces.len() > 4 * self.places.len().max(8) {
            pieces.clear();
        }
        let on_logo = |at: Vec2, [left, top, right, bottom]: [usize; 4]| {
            let [left, top, right, bottom] = [left, top, right, bottom].map(|v| v as f32);
            [(at.x - left) / (right - left).max(1.0), (at.y - top) / (bottom - top).max(1.0)]
        };
        let on_sheet = |[x, y]: [f32; 2], [left, top, right, bottom]: [usize; 4]| {
            let [left, top, right, bottom] = [left, top, right, bottom].map(|v| v as f32);
            [(left + x * (right - left)).max(0.0) as usize, (top + y * (bottom - top)).max(0.0) as usize]
        };
        let middle = |[left, top, right, bottom]: [usize; 4]| vec2((left + right) as f32 / 2.0, (top + bottom) as f32 / 2.0);
        let accent = look(ui).accent;

        // The groups, on every size.
        for (strip, place, logo, groups) in &sizes {
            let picked = pick.and_then(|at| worker::group_at(groups, on_sheet(at, *logo)));
            let frame = ui.painter().with_clip_rect(strip.intersect(canvas.space));
            let in_window = |[left, top, right, bottom]: [usize; 4]| {
                let corners = [vec2(left as f32, top as f32), vec2(right as f32, bottom as f32)].map(|corner| place.in_window(corner, pixels));
                Rect::from_points(&corners).expand(4.0)
            };
            for (number, group) in groups.iter().enumerate() {
                let chosen = picked == Some(number);
                let stroke = Stroke::new(if chosen { 2.0 } else { 1.0 }, accent);
                let outline = |around: Rect| match chosen {
                    true => {
                        frame.rect_stroke(around, 0.0, stroke, egui::StrokeKind::Outside);
                    }
                    false => {
                        let line = [around.left_top(), around.right_top(), around.right_bottom(), around.left_bottom(), around.left_top()];
                        frame.extend(egui::Shape::dashed_line(&line, stroke, 6.0, 4.0));
                    }
                };
                // One box around it, unless that would go around another group too.
                let crowded = groups.iter().enumerate().any(|(other, them)| other != number && them.parts.iter().any(|&part| worker::overlap(part, group.area)));
                if group.parts.len() == 1 || !crowded {
                    outline(in_window(group.area));
                    continue;
                }
                let places: Vec<Rect> = group.parts.iter().map(|&part| in_window(part)).collect();
                places.iter().for_each(|&around| outline(around));
                for pair in places.windows(2) {
                    frame.extend(egui::Shape::dashed_line(&[pair[0].center(), pair[1].center()], stroke, 6.0, 4.0));
                }
            }
        }

        let response = &canvas.response;
        let shift = ui.input(|i| i.modifiers.shift);
        // Shift joins logos into groups, so the pointer says so.
        if shift && (response.hovered() || boxing.is_some()) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
        }
        let size_at = |pointer: Pos2| sizes.iter().find(|(strip, ..)| strip.contains(pointer));
        let mut changed = false;
        if response.clicked()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let clicked = size_at(pointer).and_then(|(_, place, logo, groups)| {
                let at = place.on_sheet(pointer, pixels);
                let at = [at.x.max(0.0) as usize, at.y.max(0.0) as usize];
                let number = worker::group_at(groups, at)?;
                Some((*logo, groups, number, groups[number].part_at(at)?))
            });
            match clicked {
                Some((logo, groups, number, part)) => {
                    let first = pick.and_then(|at| worker::group_at(groups, on_sheet(at, logo)));
                    let here = on_logo(middle(part), logo);
                    match first {
                        Some(first) if shift && first != number => {
                            extra.joins.push(vec![pick.unwrap_or(here), here]);
                            changed = true;
                        }
                        // Shift and a click on a group that was joined splits it again.
                        _ if shift && groups[number].parts.len() > 1 => {
                            let group = &groups[number];
                            extra.joins.retain(|join| !join.iter().any(|&at| group.holds(on_sheet(at, logo))));
                            changed = true;
                        }
                        _ => {}
                    }
                    *pick = Some(here);
                }
                None => *pick = None,
            }
        }
        // A box drawn with Shift joins all that are in it.
        if response.drag_started() && shift {
            let start = ui.input(|i| i.pointer.press_origin()).or(response.interact_pointer_pos());
            *boxing = start.map(|start| [start, start]);
        }
        if let Some([start, end]) = boxing {
            if let Some(pointer) = response.interact_pointer_pos().filter(|_| response.dragged()) {
                *end = pointer;
            }
            let area = Rect::from_two_pos(*start, *end);
            let painter = ui.painter().with_clip_rect(canvas.space);
            painter.rect_filled(area, 0.0, accent.gamma_multiply(0.12));
            painter.rect_stroke(area, 0.0, Stroke::new(1.0, accent), egui::StrokeKind::Inside);
            // The logos of every group the box catches, as they will be joined.
            if let Some((_, place, _, groups)) = size_at(area.center()).or_else(|| size_at(*start)) {
                let [from, to] = [area.min, area.max].map(|corner| place.on_sheet(corner, pixels));
                let inside = Rect::from_min_max(from.to_pos2(), to.to_pos2());
                let in_window = |[left, top, right, bottom]: [usize; 4]| {
                    let corners = [vec2(left as f32, top as f32), vec2(right as f32, bottom as f32)].map(|corner| place.in_window(corner, pixels));
                    Rect::from_points(&corners).expand(4.0)
                };
                for group in groups.iter().filter(|group| group.parts.iter().any(|&part| inside.contains(middle(part).to_pos2()))) {
                    for &part in &group.parts {
                        painter.rect_filled(in_window(part), 2.0, accent.gamma_multiply(0.3));
                        painter.rect_stroke(in_window(part), 2.0, Stroke::new(2.0, accent), egui::StrokeKind::Outside);
                    }
                }
            }
            if !response.dragged() {
                if let Some((_, place, logo, groups)) = size_at(area.center()).or_else(|| size_at(*start)) {
                    let [from, to] = [area.min, area.max].map(|corner| place.on_sheet(corner, pixels));
                    let inside = Rect::from_min_max(from.to_pos2(), to.to_pos2());
                    // A place in each group that has a logo in the box, by the middle of it.
                    let caught: Vec<[f32; 2]> = groups
                        .iter()
                        .filter_map(|group| group.parts.iter().map(|&part| middle(part)).find(|&at| inside.contains(at.to_pos2())))
                        .map(|at| on_logo(at, *logo))
                        .collect();
                    if caught.len() > 1 {
                        *pick = caught.first().copied();
                        extra.joins.push(caught);
                        changed = true;
                    }
                }
                *boxing = None;
            }
        }
        changed
    }
}

/// The size and part of the logo under the pointer, as a part of the largest size, when
/// the logo has more than one part.
fn part_at(slots: &[Slot], places: &[(u64, Rect, Rect, Spot, [usize; 4])], pointer: Pos2, pixels: f32) -> Option<(u64, usize)> {
    let (number, .., place, _) = places.iter().find(|(_, strip, area, ..)| strip.intersect(*area).contains(pointer))?;
    let made = &slots.iter().find(|slot| slot.number == *number)?.made.as_ref()?.made;
    if made.logos.count() < 2 {
        return None;
    }
    let at = place.on_sheet(pointer, pixels);
    let own = made.logos.near(at.x, at.y)?;
    Some((*number, made.to_largest.get(own).copied().flatten()?))
}

// ------------------------------------------------------------------ bad bleed

/// Small arrows beside a number, one above the other. Gives true when the upper one is
/// clicked, false for the lower one.
fn step_arrows(ui: &mut Ui, on: bool, can_up: bool, can_down: bool) -> Option<bool> {
    let mut clicked = None;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for up in [true, false] {
            let able = on && if up { can_up } else { can_down };
            let sense = if able { egui::Sense::click() } else { egui::Sense::hover() };
            let (half, response) = ui.allocate_exact_size(egui::vec2(18.0, 14.0), sense);
            let visuals = if able { ui.style().interact(&response) } else { &ui.visuals().widgets.noninteractive };
            let fill = if able && response.hovered() { visuals.bg_fill } else { ui.visuals().widgets.inactive.weak_bg_fill };
            ui.painter().rect(half.shrink(0.5), 1.0, fill, visuals.bg_stroke, egui::StrokeKind::Inside);
            let c = half.center();
            let (w, h) = (4.0, 2.5);
            let points = match up {
                true => vec![egui::pos2(c.x - w, c.y + h), egui::pos2(c.x + w, c.y + h), egui::pos2(c.x, c.y - h)],
                false => vec![egui::pos2(c.x - w, c.y - h), egui::pos2(c.x + w, c.y - h), egui::pos2(c.x, c.y + h)],
            };
            let colour = if able { visuals.fg_stroke.color } else { ui.visuals().weak_text_color() };
            ui.painter().add(egui::Shape::convex_polygon(points, colour, egui::Stroke::NONE));
            let about = if up { "0.1 cm larger" } else { "0.1 cm smaller" };
            let response = response.on_hover_text(about);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, able, about));
            if response.clicked() {
                clicked = Some(up);
            }
        }
    });
    clicked
}

/// How far the AI clean-up of this logo, or of this part of it, has come, under its button.
fn cleaning_bar(ui: &mut Ui, all: &[(PathBuf, Option<usize>, String, f32)], file: &Path, part: Option<usize>) {
    let Some((_, _, text, done)) = all.iter().find(|(of, which, ..)| of == file && *which == part) else { return };
    ui.add_space(6.0);
    ui.label(RichText::new(text.as_str()).small().weak());
    let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(360.0), 4.0), egui::Sense::hover());
    let mut filled = bar;
    filled.set_width(bar.width() * done.clamp(0.0, 1.0));
    ui.painter().rect_filled(bar, 2.0, look(ui).edge);
    ui.painter().rect_filled(filled, 2.0, look(ui).accent);
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
}

/// The button that cleans up a logo with AI and puts it back.
fn ai_button(ui: &mut Ui, cleaning: bool, about: &str) -> bool {
    let text = if cleaning { "Cleaning up…" } else { "Clean up with AI" };
    ui.add_enabled(!cleaning, Button::new(text)).on_hover_text(about).clicked()
}

/// The size whose bleed the others get theirs from: the largest.
fn largest_slot(slots: &[Slot]) -> Option<&Slot> {
    match slots.iter().find_map(|slot| slot.like) {
        Some(like) => slots.iter().find(|slot| slot.size == like),
        None => slots.first(),
    }
}

/// What the bar with bad bleed needs of the logo on screen.
pub struct ForBar {
    pub file: PathBuf,
    /// The largest size, whose bleed the bar shows, with or without room around it.
    pub size: Size,
    pub trim: bool,
    /// What is done to the whole logo at that size.
    pub fix: Fix,
    pub extra: Extra,
    /// Whether it is being looked into.
    pub checking: bool,
}

impl SingleMode {
    /// The logo on screen, for the bar with bad bleed.
    pub fn for_bar(&self, trim: bool) -> Option<ForBar> {
        let item = &self.items[self.place()?];
        let largest = largest_slot(&item.slots)?;
        let checking = item.bad != Some((largest.size, trim));
        let (file, extra) = (item.path.clone(), item.extra.clone());
        Some(ForBar { file, size: largest.size, trim, fix: largest.fix, extra, checking })
    }

    /// The logos with bad bleed that were found on screen, once.
    pub fn take_found(&mut self) -> Option<(Vec<Suspect>, Thumb, [usize; 4])> {
        let at = self.place()?;
        self.items[at].found.take()
    }

    /// What was changed in the bar.
    pub fn change_from_bar(&mut self, file: &Path, mut extra: Extra, settings: &Settings) {
        let Some(item) = self.items.iter_mut().find(|item| item.path == file) else { return };
        // A new lasso gets the colour that most of its edge has.
        if let Some(source) = &item.source {
            for lasso in extra.lassos.iter_mut().filter(|lasso| lasso.solid.colour.is_none()) {
                lasso.solid.colour = source.edge_colour(&lasso.points);
            }
        }
        if item.extra != extra {
            item.extra = extra;
            if settings.saving.single.bleed {
                item.status.save_again();
            }
        }
    }

    /// Shows a part of the largest size up close. `logo` is where the logo is on it.
    pub fn zoom_to(&mut self, area: [usize; 4], logo: [usize; 4], pixels: f32) {
        let Some(at) = self.place() else { return };
        let item = &self.items[at];
        let Some(outcome) = largest_slot(&item.slots).and_then(|slot| slot.made.as_ref()) else { return };
        let made = &outcome.made;
        let [ll, lt, lr, lb] = logo.map(|v| v as f32);
        let [ml, mt, mr, mb] = made.logo.map(|v| v as f32);
        let times = (mr - ml) / (lr - ll).max(1.0);
        let to = |x: f32, y: f32| vec2(ml + (x - ll) * times, mt + (y - lt) * (mb - mt) / (lb - lt).max(1.0));
        let [left, top, right, bottom] = area.map(|v| v as f32);
        let middle = to((left + right) / 2.0, (top + bottom) / 2.0);
        let span = (right - left).max(bottom - top) * times * 1.6;
        let room = self.room.min_elem().max(100.0) * pixels;
        let scale = scale_of(made);
        self.view = View { middle: (middle - middle_of(made)) * scale, zoom: Some(room / span.max(20.0) / scale) };
    }
}

// ---------------------------------------------------------------------- view

/// Where corners of a lasso are in the window, on a size whose logo is here.
fn in_window(points: &[[f32; 2]], place: &Spot, logo: [usize; 4], pixels: f32) -> Vec<Pos2> {
    on_logo_box(points, logo).into_iter().map(|[x, y]| place.in_window(vec2(x, y), pixels)).collect()
}

/// The corner of a lasso that is at this place in the window.
fn on_logo(at: Pos2, place: &Spot, logo: [usize; 4], pixels: f32) -> [f32; 2] {
    let on = place.on_sheet(at, pixels);
    let [left, top, right, bottom] = logo.map(|v| v as f32);
    [(on.x - left) / (right - left).max(1.0), (on.y - top) / (bottom - top).max(1.0)]
}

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
    if slot.original {
        *size = source.own_size(size.tall, size.bleed, trim);
    }
    let both = source.both_sides(*size);
    let original = &mut slot.original;
    let kept = &mut slot.kept;
    line(ui, &mut |ui| {
        let (least, most) = source.sizes(size.tall, trim);
        let field = DragValue::new(&mut size.cm)
            .range(least..=most)
            .speed(0.05)
            .fixed_decimals(1)
            .update_while_editing(false)
            .suffix(" cm");
        let field = ui.add_enabled_ui(!*original, |ui| ui.add_sized([92.0, 28.0], field)).inner;
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, format!("{name} in cm")));
        field.on_hover_text(format!("Click to type, or drag. At most {} cm for this logo", short(most)));
        ui.add_space(-ui.spacing().item_spacing.x + 2.0);
        if let Some(up) = step_arrows(ui, !*original, size.cm < most, size.cm > least) {
            // A millimetre at a time, onto the next one.
            let tenths = (size.cm * 10.0).round() + if up { 1.0 } else { -1.0 };
            size.cm = (tenths / 10.0).clamp(least, most);
        }
        ui.add_space(4.0);
        for (tall, text) in [(true, "tall"), (false, "wide")] {
            if ui.radio(size.tall == tall, text).clicked() && size.tall != tall {
                // It stays as large as it was.
                let (least, most) = source.sizes(tall, trim);
                (size.tall, size.cm) = (tall, both[usize::from(tall)].clamp(least, most));
            }
        }
    });
    let about = "Makes it as large as the logo is in its file";
    let was = *original;
    tick(ui, original, "Keep original size").on_hover_text(about);
    if *original && !was {
        *kept = Some(*size);
    }
    // Back to the size it had before.
    if !*original
        && was
        && let Some(before) = kept.take()
    {
        *size = Size { bleed: size.bleed, ..before };
    }
    if *original {
        *size = source.own_size(size.tall, size.bleed, trim);
    }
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
            let range = 0.0..=WIDEST;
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

/// Gives every size the settings of this one. Each keeps its own logo.
fn same_for_every_size(slots: &mut [Slot], from: u64) {
    let Some(source) = slots.iter().find(|slot| slot.number == from) else { return };
    let (fix, found) = (source.fix, source.found);
    for other in slots.iter_mut().filter(|other| other.number != from) {
        let logo = other.fix.logo;
        let mine = |fix: Fix| Fix { logo, ..fix };
        if other.fix != mine(fix) {
            other.fix = mine(fix);
            other.found = found.map(|(new, old)| (mine(new), mine(old)));
        }
    }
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
            let made = mode.items[at].slots.iter().all(|slot| slot.ready(settings.saving.single.trim));
            if mode.busy.is_none() && made && mode.items.iter().all(ready) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("it never finished");
    }

    #[test]
    fn an_edit_reaches_every_size() {
        let file = std::env::temp_dir().join(format!("bleed-maker-edit-sizes-{}.png", std::process::id()));
        let picture = image::RgbaImage::from_fn(500, 600, |x, y| {
            let inside = (100..400).contains(&x) && (100..500).contains(&y);
            image::Rgba(if inside { [20, 60, 200, 255] } else { [0; 4] })
        });
        picture.save(&file).unwrap();
        let ctx = Context::default();
        let settings = Settings::default();
        let mut mode = SingleMode::new(&ctx);
        mode.add(vec![file.clone()]);
        finish(&mut mode, &settings);
        let size = Size { tall: true, cm: 6.0, bleed: 4.0 };
        mode.items[0].slots.push(Slot::new(99, size, Fix::nothing(0)));
        finish(&mut mode, &settings);
        let shapes = |mode: &SingleMode| -> Vec<(usize, usize)> {
            mode.items[0].slots.iter().map(|slot| slot.made.as_ref().unwrap().made.after.size()).collect()
        };
        let before = shapes(&mode);
        // The bottom half is deleted, so both get less tall.
        let outline = vec![[0.0, 0.0], [1.0, 0.0], [1.0, 0.5], [0.0, 0.5]];
        crate::edit::set(&file, crate::edit::Edits { erased: vec![crate::edit::Erase { outline, outside: true }], ..Default::default() });
        mode.reopen(&ctx, &file, &settings);
        finish(&mut mode, &settings);
        let after = shapes(&mode);
        crate::edit::set(&file, crate::edit::Edits::default());
        std::fs::remove_file(&file).unwrap();
        // Half as tall a logo becomes wider at the same height.
        assert!(after.iter().zip(&before).all(|(a, b)| a.0 > b.0), "{before:?} {after:?}");

        // A change can be undone, also when it went to every size, and so can a new size.
        mode.note_changes();
        let first = |mode: &SingleMode| (mode.items[0].slots.len(), mode.items[0].slots[0].fix, mode.items[0].slots[1].fix);
        let was = first(&mode);
        mode.items[0].slots[0].fix.clean = 3;
        let number = mode.items[0].slots[0].number;
        same_for_every_size(&mut mode.items[0].slots, number);
        assert_eq!(mode.items[0].slots[1].fix.clean, 3);
        mode.note_changes();
        mode.items[0].slots.push(Slot::new(100, size, Fix::nothing(0)));
        mode.note_changes();
        mode.undo();
        assert_eq!(mode.items[0].slots.len(), 2);
        mode.undo();
        assert_eq!(first(&mode), was);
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
        settings.new_logos.sizes[0].bleed = 1.0;
        let mut mode = SingleMode::new(&ctx);
        mode.add(vec![file.clone(), "notes.txt".into()]);
        finish(&mut mode, &settings);
        std::fs::remove_file(&file).unwrap();
        assert!(mode.items[1].is_broken());
        assert!((mode.items[0].slots[0].size.cm - 400.0 / 300.0 * 2.54).abs() < 0.01);

        let frame = |mode: &mut SingleMode, settings: &Settings, events| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)));
            let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
            let mut checkers = Checkers::default();
            ctx.run_ui(input, |ui| mode.preview(ui, settings, &mut checkers)).textures_delta.clear();
        };
        frame(&mut mode, &settings, vec![]);
        let size = Size { tall: true, cm: 6.0, bleed: 4.0 };
        mode.items[0].slots.push(Slot::new(99, size, Fix::nothing(0)));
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

        // A click on one of them is for its bleed, and looking back takes no time.
        mode.lines = vec![0.5];
        let here = pos2(300.0, 300.0);
        frame(&mut mode, &settings, vec![Input::PointerMoved(here)]);
        frame(&mut mode, &settings, button(here, true));
        frame(&mut mode, &settings, button(here, false));
        assert_eq!(mode.picked, Some(mode.items[0].slots[0].number));
        mode.items[0].slots[0].fix = Fix { clean: 2, ..Fix::nothing(0) };
        finish(&mut mode, &settings);
        let slot = &mut mode.items[0].slots[0];
        assert!(slot.made.as_ref().unwrap().made.choices.fix.clean == 2 && slot.other.is_some());
        slot.back = true;
        assert!(!slot.ready(true));
        slot.swap(true);
        assert!(slot.ready(true));
    }

    #[test]
    fn logos_are_joined_in_groups_with_shift() {
        let file = std::env::temp_dir().join(format!("bleed-maker-join-{}.png", std::process::id()));
        // Three squares in a row.
        let picture = image::RgbaImage::from_fn(900, 300, |x, y| {
            let inside = (50..250).contains(&y) && [50..250, 350..550, 650..850].iter().any(|span| span.contains(&x));
            image::Rgba(if inside { [20, 60, 200, 255] } else { [0; 4] })
        });
        picture.save(&file).unwrap();
        let ctx = Context::default();
        let mut settings = Settings::default();
        settings.saving.apart_single = true;
        let mut mode = SingleMode::new(&ctx);
        mode.add(vec![file.clone()]);
        finish(&mut mode, &settings);
        std::fs::remove_file(&file).unwrap();
        let frame = |mode: &mut SingleMode, events: Vec<Input>, modifiers| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)));
            let events = std::iter::once(Input::ModifiersChanged(modifiers)).chain(events).collect();
            let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
            let mut checkers = Checkers::default();
            ctx.run_ui(input, |ui| mode.preview(ui, &settings, &mut checkers)).textures_delta.clear();
        };
        // Until the logos on what is shown are found.
        let settle = |mode: &mut SingleMode| {
            finish(mode, &settings);
            for _ in 0..500 {
                frame(mode, vec![], Modifiers::NONE);
                let shown = Arc::as_ptr(&mode.items[0].slots[0].made.as_ref().unwrap().made.after) as usize;
                if mode.pieces.get(&shown).is_some_and(|(_, found)| found.lock().unwrap().is_some()) {
                    return frame(mode, vec![], Modifiers::NONE);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("the logos were never found");
        };
        settle(&mut mode);
        let groups = |mode: &SingleMode| -> Vec<usize> {
            let made = &mode.items[0].slots[0].made.as_ref().unwrap().made;
            let pieces = worker::pieces_of(made.after.sheet());
            let mut sizes: Vec<usize> = worker::join_pieces(pieces, &mode.items[0].extra.joins_on(made.logo)).iter().map(|group| group.parts.len()).collect();
            sizes.sort_unstable();
            sizes
        };
        assert_eq!(groups(&mode), [1, 1, 1]);

        // A box with Shift around the first two, from above them on the left to below the
        // middle of the second.
        let (shift, middle) = (Modifiers::SHIFT, 290.0);
        let button = |pos, pressed| vec![Input::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::SHIFT }];
        let (from, to) = (pos2(20.0, middle - 140.0), pos2(470.0, middle + 140.0));
        frame(&mut mode, vec![Input::PointerMoved(from)], shift);
        frame(&mut mode, button(from, true), shift);
        for step in 1..=5 {
            frame(&mut mode, vec![Input::PointerMoved(from + (to - from) * step as f32 / 5.0)], shift);
        }
        let view = mode.view;
        frame(&mut mode, button(to, false), shift);
        assert_eq!(mode.view.middle, view.middle, "the view stays where it is");
        assert_eq!(mode.items[0].extra.joins.len(), 1);
        assert_eq!(groups(&mode), [1, 2]);
        // And at another size too, with the same places.
        let size = Size { tall: false, cm: 40.0, bleed: 2.0 };
        mode.items[0].slots.push(Slot::new(99, size, Fix::nothing(0)));
        finish(&mut mode, &settings);
        let made = &mode.items[0].slots[1].made.as_ref().unwrap().made;
        let pieces = worker::pieces_of(made.after.sheet());
        assert_eq!(worker::join_pieces(pieces, &mode.items[0].extra.joins_on(made.logo)).len(), 2);
        mode.items[0].slots.pop();
        mode.view = WHOLE_SHEET;
        settle(&mut mode);

        // Shift and a click on the joined group splits it again.
        let first = pos2(from.x + 120.0, middle);
        frame(&mut mode, vec![Input::PointerMoved(first)], shift);
        frame(&mut mode, button(first, true), shift);
        frame(&mut mode, button(first, false), shift);
        assert!(mode.items[0].extra.joins.is_empty());
        assert_eq!(groups(&mode), [1, 1, 1]);
        // A click on one, then Shift and a click on another joins those two.
        let last = pos2(800.0 - first.x, middle);
        let plain = |pos, pressed| vec![Input::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }];
        mode.note_changes();
        frame(&mut mode, vec![Input::PointerMoved(first)], Modifiers::NONE);
        frame(&mut mode, plain(first, true), Modifiers::NONE);
        frame(&mut mode, plain(first, false), Modifiers::NONE);
        frame(&mut mode, vec![Input::PointerMoved(last)], shift);
        frame(&mut mode, button(last, true), shift);
        frame(&mut mode, button(last, false), shift);
        assert_eq!(groups(&mode), [1, 2]);
        // Which can be undone.
        mode.note_changes();
        mode.undo();
        assert!(mode.items[0].extra.joins.is_empty());
    }

    #[test]
    fn files_of_a_mail_start_with_their_own_sizes() {
        let files = ["logo", "one", "two"].map(|name| std::env::temp_dir().join(format!("bleed-maker-wished-{name}-{}.png", std::process::id())));
        for file in &files {
            image::RgbaImage::from_pixel(600, 300, image::Rgba([20, 60, 200, 255])).save(file).unwrap();
        }
        let (ctx, mut settings) = (Context::default(), Settings::default());
        settings.new_logos.count = 2;
        settings.new_logos.sizes[0] = NewSize { fixed: true, tall: false, cm: 11.0, bleed: 0.6 };
        settings.new_logos.sizes[1] = NewSize { fixed: true, tall: false, cm: 30.0, bleed: 0.6 };
        let wide = |cm| crate::mail_sum::Wish { width: Some(cm), height: None };
        let mut mode = SingleMode::new(&ctx);
        let [logo, one, two] = files.clone();
        mode.add_in_sizes(vec![(logo.clone(), vec![wide(24.0), wide(10.0)]), (one, vec![wide(20.0)]), (two, Vec::new())]);
        finish(&mut mode, &settings);
        let sizes = |mode: &SingleMode| -> Vec<Vec<f32>> { mode.items.iter().map(|item| item.slots.iter().map(|slot| slot.size.cm).collect()).collect() };
        assert_eq!(sizes(&mode), [vec![24.0, 10.0], vec![20.0], vec![11.0, 30.0]]);
        assert_eq!(mode.mail_sizes(&logo).len(), 2);
        // Brought in again without sizes, it gets the usual ones.
        mode.add_in_sizes(vec![(logo.clone(), Vec::new())]);
        finish(&mut mode, &settings);
        assert_eq!(sizes(&mode)[2], [11.0, 30.0]);
        assert!(mode.mail_sizes(&logo).is_empty());
        files.iter().for_each(|file| std::fs::remove_file(file).unwrap());
    }

    #[test]
    fn new_logos_start_with_the_chosen_sizes() {
        let file = std::env::temp_dir().join(format!("bleed-maker-starts-{}.png", std::process::id()));
        let picture = image::RgbaImage::from_pixel(600, 300, image::Rgba([20, 60, 200, 255]));
        picture.save(&file).unwrap();
        let (ctx, mut settings) = (Context::default(), Settings::default());
        settings.new_logos.count = 3;
        settings.new_logos.sizes[0] = NewSize { fixed: true, tall: false, cm: 10.0, bleed: 1.0 };
        settings.new_logos.sizes[1] = NewSize { fixed: true, tall: false, cm: 20.0, bleed: 2.0 };
        let mut mode = SingleMode::new(&ctx);
        mode.add(vec![file.clone()]);
        finish(&mut mode, &settings);
        std::fs::remove_file(&file).unwrap();
        let sizes: Vec<Size> = mode.items[0].slots.iter().map(|slot| slot.size).collect();
        let size = |tall, cm, bleed| Size { tall, cm, bleed };
        assert_eq!(sizes, [size(false, 10.0, 1.0), size(false, 20.0, 2.0), size(true, 5.0, 0.6)]);
        assert_eq!(mode.marked, [file]);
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
