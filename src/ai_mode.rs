//! The part of the window that sends pictures to Google's image model, Nano Banana 3: to
//! remove a background, upscale, clean up a bad logo or make it ready for vector. Every result
//! is a new file in the list; the original is never changed. Nothing is sent without a key,
//! and costs are shown in kroner before and after.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, Sender},
    },
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Button, CursorIcon, DragValue, Frame, Label, Layout, Margin, Modal, Pos2, Rect, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Ui, UiBuilder, vec2,
};

use crate::{
    Mode,
    ai_http::Stop,
    ai_key,
    ai_worker::{self, CHANGED_A_LOT, Command, Event, Setup, Turn, is_svg},
    gemini::{self, Ask, Size, Task},
    image_file::{is_image, is_pdf},
    look::{self, bold, look, number, tick},
    parts::{
        Canvas, Checkers, PASTE_HINT, View, WHOLE_SHEET, Wishes, add_buttons, file_name, good_colour, primary,
        scroll_controls, show_in_folder, status_line, view_buttons, warning_colour,
    },
    picture::Picture,
    preview::Photo,
    settings::{Backdrop, Hold, Settings},
    thumb::Thumb,
};

/// Where Google gives out API keys.
const KEY_PAGE: &str = "https://aistudio.google.com/apikey";
/// Kroner for a dollar until Norges Bank has been asked.
const RATE: f64 = 10.0;
/// How many pictures are kept open at once. The work PC has little memory to spare.
const ROOM: usize = 8;

#[derive(Clone, Debug, PartialEq)]
enum State {
    Opening,
    Ready,
    Unreadable(String),
    Queued,
    Sending(Instant),
    /// Why, and when it is tried again.
    Waiting(String, Instant),
    Done,
    Failed(String),
    Stopped,
}

/// An outline as it is shown: for which file, outline and copy of the picture, and where.
type RingShown = ((PathBuf, crate::ring::Ring, usize), egui::TextureHandle, [f32; 4]);

/// What was written for the AI about one file. Each file has its own, as they seldom need
/// the same.
#[derive(Clone, Debug, Default, PartialEq)]
struct Words {
    /// What the text in the picture says.
    reads: String,
    /// Added to what each task asks for, and the whole instruction for Own instructions.
    extra: String,
    own: String,
    /// A picture sent along with it, to show what is wanted.
    reference: Option<PathBuf>,
}

struct Item {
    path: PathBuf,
    /// The original, for a file that was made here.
    of: Option<PathBuf>,
    state: State,
    picture: Option<Picture<Photo>>,
    thumb: Option<Thumb>,
    size: Option<(u32, u32)>,
    /// The newest file made of this one.
    made: Option<PathBuf>,
    /// For a file that was made here: what was done, what it cost in kroner, and how much
    /// changed, in percent.
    task: Option<Task>,
    cost: Option<f64>,
    changed: Option<f32>,
    /// What it is being sent for.
    sent_as: Option<Task>,
    words: Words,
    opening: bool,
    used: u64,
}

impl Item {
    fn new(path: PathBuf) -> Self {
        let state = match is_image(&path) || is_pdf(&path) {
            true => State::Opening,
            false => State::Unreadable("This kind of file can't be used".into()),
        };
        Self {
            path,
            of: None,
            state,
            picture: None,
            thumb: None,
            size: None,
            made: None,
            task: None,
            cost: None,
            changed: None,
            sent_as: None,
            words: Words::default(),
            opening: false,
            used: 0,
        }
    }

    fn busy(&self) -> bool {
        matches!(self.state, State::Queued | State::Sending(_) | State::Waiting(..))
    }

    /// Can be sent now, if asked to. A vector made here can't, but the picture beside it can.
    fn can_send(&self) -> bool {
        !is_svg(&self.path) && matches!(self.state, State::Ready | State::Done | State::Failed(_) | State::Stopped)
    }
}

/// What is chosen here, kept in its own file next to the other settings. Never the key.
#[derive(Clone, Debug, PartialEq)]
struct Prefs {
    task: Task,
    size: Size,
    /// The result as large as the original, instead of `size`.
    keep_size: bool,
    ask_each: bool,
    /// Most kroner to spend in a day.
    limit: f64,
    /// Spent on this day, in kroner.
    day: String,
    spent: f64,
    /// Kroner for a dollar, and the day that was found out.
    rate: f64,
    rate_day: String,
    /// What was asked for lately, the newest first, to use again: added to a task, and as
    /// Own instructions.
    recent: [Vec<String>; 2],
}

/// As many as are kept of each.
const RECENT: usize = 8;

impl Default for Prefs {
    fn default() -> Self {
        Self {
            task: Task::Background,
            size: Size::Two,
            keep_size: false,
            ask_each: true,
            limit: 20.0,
            day: String::new(),
            spent: 0.0,
            rate: RATE,
            rate_day: String::new(),
            recent: Default::default(),
        }
    }
}

/// Next to the other settings.
fn prefs_file() -> PathBuf {
    let folder = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default());
    folder.join("Bleed Maker").join("ai.txt")
}

impl Prefs {
    fn parse(text: &str) -> Self {
        let mut me = Self::default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let number = || value.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0);
            match key {
                "task" => me.task = Task::from_key(value).unwrap_or(me.task),
                "size" if value == "original" => me.keep_size = true,
                "size" => (me.size, me.keep_size) = (Size::from_name(value).unwrap_or(me.size), false),
                "ask each" => me.ask_each = value != "no",
                "daily limit" => me.limit = number().unwrap_or(me.limit),
                "day" => me.day = value.into(),
                "spent" => me.spent = number().unwrap_or(0.0),
                "rate" => me.rate = number().filter(|v| (2.0..50.0).contains(v)).unwrap_or(me.rate),
                "rate day" => me.rate_day = value.into(),
                "recent extra" => me.recent[0].push(value.into()),
                "recent own" => me.recent[1].push(value.into()),
                _ => {}
            }
        }
        me
    }

    fn to_text(&self) -> String {
        let mut text = String::new();
        let yes_no = if self.ask_each { "yes" } else { "no" };
        let lines = [
            ("task", self.task.key().to_string()),
            ("size", if self.keep_size { "original".into() } else { self.size.name().into() }),
            ("ask each", yes_no.into()),
            ("daily limit", self.limit.to_string()),
            ("day", self.day.clone()),
            ("spent", self.spent.to_string()),
            ("rate", self.rate.to_string()),
            ("rate day", self.rate_day.clone()),
        ];
        for (key, value) in lines {
            let _ = writeln!(text, "{key}={value}");
        }
        for (key, all) in ["recent extra", "recent own"].into_iter().zip(&self.recent) {
            for words in all {
                let _ = writeln!(text, "{key}={words}");
            }
        }
        text
    }

    /// Keeps what was asked for, on one line, as the newest.
    fn remember(&mut self, own: bool, words: &str) {
        let words = one_line(words);
        if !words.is_empty() {
            let all = &mut self.recent[usize::from(own)];
            all.retain(|old| *old != words);
            all.insert(0, words);
            all.truncate(RECENT);
        }
    }

    fn load(file: &Path) -> Self {
        Self::parse(&std::fs::read_to_string(file).unwrap_or_default())
    }

    fn save_to(&self, file: &Path) {
        if let Some(folder) = file.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = std::fs::write(file, self.to_text());
    }

    /// Spent today, in kroner.
    fn today(&self) -> f64 {
        if self.day == today() { self.spent } else { 0.0 }
    }

    fn pay(&mut self, dollars: f64) {
        if self.day != today() {
            (self.day, self.spent) = (today(), 0.0);
        }
        self.spent += dollars * self.rate;
    }

    fn estimate(&self) -> f64 {
        gemini::estimate(self.task, self.size) * self.rate
    }
}

/// Written text on one line, as the settings file has one line for each setting.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Today's date here, as 2026-12-15.
pub fn today() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: Windows fills in the whole struct.
    let time = unsafe {
        let mut time = std::mem::zeroed();
        GetLocalTime(&mut time);
        time
    };
    format!("{:04}-{:02}-{:02}", time.wYear, time.wMonth, time.wDay)
}

pub fn open_web_page(url: &str) {
    use windows_sys::Win32::{UI::Shell::ShellExecuteW, UI::WindowsAndMessaging::SW_SHOWNORMAL};
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (open, url) = (wide("open"), wide(url));
    // SAFETY: the strings end with a zero and live until after the call.
    unsafe { ShellExecuteW(std::ptr::null_mut(), open.as_ptr(), url.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
}

/// The screen where the key is added.
#[derive(Default)]
struct Guide {
    /// What was typed or pasted. Cleared once it is saved.
    key: String,
    testing: bool,
    tested: Option<Result<(), String>>,
    problem: Option<String>,
}

pub struct AiMode {
    /// One worker sends, the other opens pictures, so that those don't wait for Google.
    commands: Sender<Command>,
    events: Receiver<Event>,
    opener: Sender<Command>,
    opened: Receiver<Event>,
    stop: Arc<Stop>,
    items: Vec<Item>,
    selected: Option<PathBuf>,
    prefs: Prefs,
    /// Where those are kept.
    prefs_at: PathBuf,
    /// Something to say for a moment.
    pub message: Option<String>,
    has_key: bool,
    photocraft: bool,
    guide: Guide,
    /// The key screen, also once there is a key.
    guide_open: bool,
    /// The outline under the picture on the screen, as it was made last.
    ring_shown: Option<RingShown>,
    /// Files waiting for a yes before they are sent.
    asking: Vec<PathBuf>,
    /// The key or mouse button that shows the original while it is held, from the settings.
    before_key: Hold,
    /// Whether the button for that is held down.
    before_held: bool,
    view: View,
    clearing: bool,
    rate_asked: bool,
    clock: u64,
    /// Logos cut out of a file in another tab, to be put back there once they are cleaned.
    parts: Vec<PathBuf>,
    /// Those that are finished: what was sent, and the new file or why there is none.
    parts_done: Vec<(PathBuf, Result<PathBuf, String>)>,
    /// Files that were made here by turning a picture, which are turned again in place.
    turned: Vec<PathBuf>,
    /// Pictures that are being turned.
    turning: Vec<PathBuf>,
    /// Small pictures of the references that files have.
    references: Vec<(PathBuf, Option<Thumb>)>,
    /// Pictures to show in the window beside the work.
    pub to_show: Vec<(PathBuf, Vec<PathBuf>)>,
}

impl AiMode {
    pub fn new(ctx: &egui::Context) -> Self {
        Self::with(ctx, Setup::default(), ai_key::saved().is_some(), prefs_file())
    }

    fn with(ctx: &egui::Context, setup: Setup, has_key: bool, prefs_at: PathBuf) -> Self {
        let stop = Arc::new(Stop::default());
        let wake = ctx.clone();
        let (commands, events) = ai_worker::start(setup.clone(), stop.clone(), move || wake.request_repaint());
        let wake = ctx.clone();
        let (opener, opened) = ai_worker::start(setup, Arc::new(Stop::default()), move || wake.request_repaint());
        Self {
            commands,
            events,
            opener,
            opened,
            stop,
            items: Vec::new(),
            selected: None,
            prefs: Prefs::load(&prefs_at),
            prefs_at,
            message: None,
            has_key,
            photocraft: ai_key::photocraft_has_one(),
            guide: Guide::default(),
            guide_open: false,
            ring_shown: None,
            asking: Vec::new(),
            before_key: Settings::default().before,
            before_held: false,
            view: WHOLE_SHEET,
            clearing: false,
            rate_asked: false,
            clock: 0,
            parts: Vec::new(),
            parts_done: Vec::new(),
            turned: Vec::new(),
            turning: Vec::new(),
            references: Vec::new(),
            to_show: Vec::new(),
        }
    }

    /// Asks a pretend Google instead, without a word to the bank.
    #[cfg(test)]
    pub fn pretend(ctx: &egui::Context, server: String, folder: &Path) -> Self {
        let setup = Setup { server, key: Some("made-up-key-for-tests-0000000000".into()) };
        let mut mode = Self::with(ctx, setup, true, folder.join("ai.txt"));
        mode.prefs = Prefs { ask_each: true, rate: 10.0, rate_day: today(), ..Prefs::default() };
        mode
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

    /// The file on screen, for the tool bar. Not a vector, which the tools can't open.
    pub fn usable(&self) -> Option<&Path> {
        let item = self.items.iter().find(|item| Some(&item.path) == self.selected.as_ref())?;
        (!matches!(item.state, State::Unreadable(_)) && !is_svg(&item.path)).then_some(&*item.path)
    }

    /// Puts files that were made of `source` right below it.
    pub fn put_after(&mut self, files: &[PathBuf], source: &Path) {
        crate::parts::put_after(&mut self.items, files, source, |item| &item.path);
    }

    pub fn add(&mut self, files: Vec<PathBuf>) {
        self.clearing = false;
        let mut first = None;
        for path in files {
            if !self.items.iter().any(|item| item.path == path) {
                self.items.push(Item::new(path.clone()));
            }
            first = first.or(Some(path));
        }
        if let Some(path) = first {
            self.select(path);
        }
    }

    pub fn select(&mut self, path: PathBuf) {
        if self.selected.as_ref() == Some(&path) {
            return;
        }
        self.clock += 1;
        let clock = self.clock;
        let pair = self.pair_of(&path);
        for item in &mut self.items {
            if item.path == path || pair.as_ref() == Some(&item.path) {
                item.used = clock;
            } else {
                // Only what is on screen needs the graphics card.
                item.picture.iter_mut().for_each(Picture::leave_screen);
            }
        }
        self.selected = Some(path);
        self.view = WHOLE_SHEET;
    }

    /// Opens a file again after something was changed in it.
    pub fn reopen(&mut self, file: &Path) {
        if let Some(item) = self.items.iter_mut().find(|item| item.path == file) {
            (item.picture, item.thumb, item.opening) = (None, None, false);
            if item.state == State::Done || matches!(item.state, State::Unreadable(_)) {
                item.state = State::Opening;
            }
        }
    }

    /// The other half of what is compared: the original of a new file, or the newest file
    /// made of an original.
    fn pair_of(&self, path: &Path) -> Option<PathBuf> {
        let item = self.items.iter().find(|item| item.path == path)?;
        let other = item.of.clone().or_else(|| item.made.clone())?;
        self.items.iter().any(|item| item.path == other).then_some(other)
    }

    /// The originals that the Send button sends: those that don't have a file made with the
    /// chosen task yet.
    fn to_send(&self) -> Vec<PathBuf> {
        let task = self.prefs.task;
        let has_it = |item: &Item| self.items.iter().any(|made| made.of.as_ref() == Some(&item.path) && made.task == Some(task));
        // Not a reference picture, which goes along with another.
        let is_reference = |item: &Item| self.items.iter().any(|other| other.words.reference.as_ref() == Some(&item.path));
        // Own instructions are only for the files they were written for.
        let is_written = |item: &Item| task != Task::Own || !item.words.own.trim().is_empty();
        let waiting = self.items.iter().filter(|item| item.of.is_none() && item.can_send() && !has_it(item) && !is_reference(item) && is_written(item));
        waiting.map(|item| item.path.clone()).collect()
    }

    fn find(&mut self, path: &Path) -> Option<&mut Item> {
        self.items.iter_mut().find(|item| item.path == path)
    }

    fn busy(&self) -> bool {
        self.items.iter().any(Item::busy) || !self.asking.is_empty()
    }

    /// Whether a key was added, so that something can be sent.
    pub fn has_key(&self) -> bool {
        self.has_key
    }

    /// Whether every file is to be asked about before it is sent.
    pub fn asks_each(&self) -> bool {
        self.prefs.ask_each
    }

    /// About what cleaning up a logo at this size costs, in kroner.
    pub fn cost_of_part(&self, size: Size) -> String {
        gemini::kroner(gemini::estimate(Task::CleanCutout, size) * self.prefs.rate)
    }

    /// Sends a logo that was cut out of a file in another tab, to be cleaned up and lose
    /// its background. `take_parts` gives it back once it is done.
    pub fn send_part(&mut self, crop: PathBuf, size: Size) -> Result<(), String> {
        if !self.has_key {
            return Err("Add your Google API key in Touch-up first".into());
        }
        let waiting = self.items.iter().filter(|item| item.busy()).count() as f64;
        let estimate = gemini::estimate(Task::CleanCutout, size) * self.prefs.rate;
        if self.prefs.today() + waiting * self.prefs.estimate() + estimate > self.prefs.limit + 0.001 {
            let limit = gemini::kroner(self.prefs.limit);
            return Err(format!("Today's limit of {limit} is reached. Change it in Touch-up to send more"));
        }
        if !self.items.iter().any(|item| item.path == crop) {
            self.items.push(Item::new(crop.clone()));
        }
        self.parts.retain(|part| *part != crop);
        self.parts.push(crop.clone());
        let ask = Ask { task: Task::CleanCutout, size, text: String::new(), see_through: false, extra: String::new(), keep_size: false, reference: None };
        let round = self.stop.round();
        if let Some(item) = self.find(&crop) {
            (item.state, item.sent_as) = (State::Queued, Some(ask.task));
            let _ = self.commands.send(Command::Run { file: crop, ask, round });
        }
        Ok(())
    }

    /// How far a logo sent from Single logo has come: what is happening, and how much of it
    /// is done, from 0 to 1. Google doesn't say how far it is, so that part goes by how long
    /// it usually takes.
    pub fn part_progress(&self, crop: &Path) -> Option<(String, f32)> {
        let item = self.items.iter().find(|item| item.path == crop)?;
        match &item.state {
            State::Opening | State::Ready | State::Queued => Some(("Getting it ready to send".into(), 0.03)),
            State::Sending(since) => {
                let seconds = since.elapsed().as_secs_f32();
                let part = 0.05 + 0.85 * (1.0 - (-1.8 * seconds / usual_time(item.size)).exp());
                Some((format!("Google is cleaning it up… {}", minutes(seconds as u64)), part.min(0.9)))
            }
            State::Waiting(_, until) => {
                let left = until.saturating_duration_since(Instant::now()).as_secs();
                Some((format!("Google is busy. Trying again in {left} s"), 0.05))
            }
            _ => None,
        }
    }

    /// Logos sent from another tab that are finished: what was sent, and the new file.
    pub fn take_parts(&mut self) -> Vec<(PathBuf, Result<PathBuf, String>)> {
        std::mem::take(&mut self.parts_done)
    }

    /// When a logo sent from another tab is done, says so.
    fn part_done(&mut self, path: &Path, result: Result<PathBuf, String>) {
        if let Some(at) = self.parts.iter().position(|part| part == path) {
            self.parts.remove(at);
            self.parts_done.push((path.to_owned(), result));
        }
    }

    fn words_of(&self, path: &Path) -> Words {
        self.items.iter().find(|item| item.path == path).map(|item| item.words.clone()).unwrap_or_default()
    }

    /// What is asked for this file.
    fn ask(&self, path: &Path) -> Ask {
        let words = self.words_of(path);
        let extra = if self.prefs.task == Task::Own { &words.own } else { &words.extra };
        let (task, size, text) = (self.prefs.task, self.prefs.size, words.reads.trim().to_string());
        Ask { task, size, text, see_through: false, extra: one_line(extra), keep_size: self.prefs.keep_size, reference: words.reference }
    }

    // ---------------------------------------------------------------- work

    /// Takes what is finished, and opens what is needed.
    pub fn work(&mut self) {
        while let Ok(event) = self.opened.try_recv() {
            self.take(event);
        }
        while let Ok(event) = self.events.try_recv() {
            self.take(event);
        }
        if self.has_key && !self.rate_asked && self.prefs.rate_day != today() {
            self.rate_asked = true;
            let _ = self.opener.send(Command::Rate);
        }
        // What is on screen first, then the rest of the list for its pictures, while there is room.
        let wanted = self.selected.clone().into_iter().chain(self.selected.as_ref().and_then(|s| self.pair_of(s)));
        let wanted: Vec<PathBuf> = wanted.collect();
        let open = self.items.iter().filter(|item| item.picture.is_some() || item.opening).count();
        let next = self.items.iter().position(|item| {
            let needed = wanted.contains(&item.path) || item.thumb.is_none();
            needed && item.picture.is_none() && !item.opening && !matches!(item.state, State::Unreadable(_))
        });
        let Some(next) = next else { return };
        if open >= ROOM {
            let oldest = self.items.iter_mut().filter(|item| item.picture.is_some() && !wanted.contains(&item.path));
            if let Some(item) = oldest.min_by_key(|item| item.used) {
                item.picture = None;
            }
        }
        let item = &mut self.items[next];
        item.opening = true;
        let _ = self.opener.send(Command::Open(item.path.clone()));
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::Opened(path, opened) => {
                if let Some((_, thumb)) = self.references.iter_mut().find(|(reference, _)| *reference == path) {
                    *thumb = Some(Thumb::new(&*opened.photo));
                }
                let Some(item) = self.find(&path) else { return };
                item.thumb.get_or_insert_with(|| Thumb::new(&*opened.photo));
                (item.picture, item.size, item.opening) = (Some(Picture::new(opened.photo)), Some(opened.size), false);
                if item.state == State::Opening {
                    item.state = State::Ready;
                }
            }
            Event::Unreadable(path, why) => {
                if let Some(item) = self.find(&path) {
                    (item.state, item.opening) = (State::Unreadable(why), false);
                }
            }
            Event::Sending(path) => {
                if let Some(item) = self.find(&path) {
                    item.state = State::Sending(Instant::now());
                }
            }
            Event::Waiting(path, why, seconds) => {
                if let Some(item) = self.find(&path) {
                    item.state = State::Waiting(why, Instant::now() + Duration::from_secs(seconds));
                }
            }
            Event::Done(path, made) => {
                self.prefs.pay(made.cost);
                self.prefs.save_to(&self.prefs_at);
                let kr = made.cost * self.prefs.rate;
                self.items.retain(|item| item.path != made.file);
                let Some(at) = self.items.iter().position(|item| item.path == path) else { return };
                let original = &mut self.items[at];
                let task = original.sent_as.take().unwrap_or(self.prefs.task);
                (original.state, original.made) = (State::Done, Some(made.file.clone()));
                let mut new = Item::new(made.file.clone());
                // The same logo, so what was asked can be seen and changed.
                new.words = original.words.clone();
                new.of = Some(path.clone());
                new.state = State::Ready;
                new.thumb = Some(Thumb::new(&*made.opened.photo));
                new.picture = Some(Picture::new(made.opened.photo));
                new.size = Some(made.opened.size);
                (new.task, new.cost, new.changed) = (Some(task), Some(kr), Some(made.changed));
                // Below its original, after those made of it before.
                let after = self.items.iter().rposition(|item| item.of.as_ref() == new.of.as_ref()).unwrap_or(at);
                self.items.insert((after + 1).min(self.items.len()), new);
                if made.changed > CHANGED_A_LOT && !self.parts.contains(&path) {
                    self.message = Some("The AI changed this one a lot. Check the shapes and letters".into());
                }
                self.part_done(&path, Ok(made.file.clone()));
                // Shown at once, if nothing else was looked at meanwhile.
                if self.selected.as_ref() == self.items.get(at).map(|item| &item.path) {
                    self.select(made.file);
                }
            }
            Event::Failed(path, why, cost) => {
                if cost > 0.0 {
                    self.prefs.pay(cost);
                    self.prefs.save_to(&self.prefs_at);
                }
                if let Some(item) = self.find(&path) {
                    item.state = State::Failed(why.clone());
                }
                self.part_done(&path, Err(why));
            }
            Event::Stopped(path) => {
                if let Some(item) = self.find(&path) {
                    item.state = State::Stopped;
                }
                self.part_done(&path, Err("Stopped".into()));
            }
            Event::Rate(rate) => {
                (self.prefs.rate, self.prefs.rate_day) = (rate, today());
                self.prefs.save_to(&self.prefs_at);
            }
            Event::KeyTested(result) => (self.guide.testing, self.guide.tested) = (false, Some(result)),
            Event::Turned(old, result) => {
                self.turning.retain(|path| *path != old);
                match result {
                    Ok(new) => self.put_in_place_of(&old, new),
                    Err(why) => self.message = Some(format!("The picture wasn't turned: {why}")),
                }
            }
        }
    }

    /// Turns or flips a picture. The first time into a new file beside it, which takes its
    /// place in the list, and after that in that file.
    fn turn(&mut self, path: PathBuf, how: Turn) {
        if self.turning.contains(&path) {
            return;
        }
        let to = match self.turned.contains(&path) {
            true => path.clone(),
            false => {
                let named = |n: u32| crate::settings::made_name(&path, crate::settings::Made::Turned, n, "png");
                (1..1000).map(named).find(|path| !path.exists() && !self.has(path)).unwrap_or_else(|| named(1000))
            }
        };
        self.turning.push(path.clone());
        let _ = self.opener.send(Command::Turn { file: path, how, to });
    }

    /// Sends this picture along with each one from now on, to show what is wanted.
    /// Opens a picture for its small picture. Gives it if it can be a reference.
    fn as_reference(&mut self, path: PathBuf) -> Option<PathBuf> {
        if !is_image(&path) && !is_pdf(&path) {
            self.message = Some("Only a picture or a PDF can be a reference".into());
            return None;
        }
        let _ = self.opener.send(Command::Open(path.clone()));
        self.references.retain(|(old, _)| *old != path);
        self.references.push((path.clone(), None));
        Some(path)
    }

    /// Sends this picture along with the file on the screen, and with no other.
    fn use_as_reference(&mut self, path: PathBuf) {
        let Some(on) = self.selected.clone().filter(|on| *on != path) else { return };
        let reference = self.as_reference(path);
        if reference.is_some()
            && let Some(item) = self.find(&on)
        {
            item.words.reference = reference;
        }
    }

    /// The place to give a reference picture, below the words for the AI.
    fn reference_controls(&mut self, ui: &mut Ui, reference: &mut Option<PathBuf>) {
        ui.add_space(8.0);
        let about = "A picture that shows what the customer wants, such as a font or how the logo should look. \
                     It is sent along with the file on the screen. Say above how the AI should use it";
        ui.label(RichText::new("Reference picture (optional)").small().weak()).on_hover_text(about);
        let mut remove = false;
        match reference.as_ref() {
            Some(path) => {
                let thumb = self.references.iter().find(|(known, _)| known == path).and_then(|(_, thumb)| thumb.as_ref());
                ui.horizontal(|ui| {
                    let (place, _) = ui.allocate_exact_size(vec2(48.0, 36.0), Sense::hover());
                    if let Some(thumb) = thumb {
                        let size = thumb.size() * (place.width() / thumb.size().x).min(place.height() / thumb.size().y);
                        let place = Rect::from_center_size(place.center(), size);
                        let whole = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
                        ui.painter().image(thumb.texture(ui.ctx()).id(), place, whole, egui::Color32::WHITE);
                    }
                    ui.painter().rect_stroke(place, 0.0, Stroke::new(1.0, look(ui).edge), egui::StrokeKind::Outside);
                    remove = ui.small_button("Remove").on_hover_text("Sends no reference picture with this file").clicked();
                    ui.add(Label::new(RichText::new(file_name(path)).small()).truncate());
                });
            }
            None => {
                let mut chosen = None;
                ui.horizontal(|ui| {
                    if ui.small_button("Choose…").on_hover_text(about).clicked() {
                        let kinds: Vec<&str> = crate::image_file::KINDS.into_iter().chain(["pdf"]).collect();
                        chosen = crate::icon::dialog().set_title("Choose a reference picture").add_filter("Images and PDFs", &kinds).pick_file();
                    }
                    if ui.small_button("Paste").on_hover_text("Pastes a copied picture as the reference").clicked() {
                        match crate::paste::paste() {
                            Ok(crate::paste::Pasted::Image(path)) => chosen = Some(path),
                            Ok(crate::paste::Pasted::Files(files)) => chosen = files.into_iter().next(),
                            Err(why) => self.message = Some(why),
                        }
                    }
                });
                ui.label(RichText::new("Or right-click a picture in the list").small().weak());
                if let Some(path) = chosen {
                    *reference = self.as_reference(path);
                }
            }
        }
        if remove {
            *reference = None;
        }
    }

    /// A file that was turned takes the place of the one it was made of.
    fn put_in_place_of(&mut self, old: &Path, new: PathBuf) {
        if !self.turned.contains(&new) {
            self.turned.push(new.clone());
        }
        for item in &mut self.items {
            if item.path == old {
                item.path = new.clone();
                (item.picture, item.thumb, item.opening, item.size) = (None, None, false, None);
                if !item.busy() {
                    item.state = State::Opening;
                }
            }
            if item.of.as_deref() == Some(old) {
                item.of = Some(new.clone());
            }
            if item.made.as_deref() == Some(old) {
                item.made = Some(new.clone());
            }
            if item.words.reference.as_deref() == Some(old) {
                item.words.reference = Some(new.clone());
            }
        }
        if self.references.iter().any(|(path, _)| path == old) {
            self.references.retain(|(path, _)| path != old && *path != new);
            // Its picture comes with the file, which is opened again.
            self.references.push((new.clone(), None));
        }
        if self.selected.as_deref() == Some(old) {
            self.selected = Some(new);
        }
    }

    /// Sends these, after asking if that was chosen.
    fn send(&mut self, paths: Vec<PathBuf>) {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|path| self.items.iter().any(|i| i.path == *path && i.can_send())).collect();
        if self.prefs.ask_each {
            self.asking.extend(paths);
        } else {
            paths.into_iter().for_each(|path| self.queue(path));
        }
    }

    fn queue(&mut self, path: PathBuf) {
        let waiting = self.items.iter().filter(|item| item.busy()).count() as f64;
        let estimate = self.prefs.estimate();
        if self.prefs.today() + (waiting + 1.0) * estimate > self.prefs.limit + 0.001 {
            let limit = gemini::kroner(self.prefs.limit);
            self.message = Some(format!("Today's limit of {limit} is reached. Change it on the right to send more"));
            self.asking.clear();
            return;
        }
        let ask = self.ask(&path);
        self.prefs.remember(ask.task == Task::Own, &ask.extra);
        self.prefs.save_to(&self.prefs_at);
        let round = self.stop.round();
        if let Some(item) = self.find(&path) {
            (item.state, item.sent_as) = (State::Queued, Some(ask.task));
            let _ = self.commands.send(Command::Run { file: path, ask, round });
        }
    }

    /// Stops what is being sent, and what waits to be.
    fn stop_all(&mut self) {
        self.stop.stop();
        self.asking.clear();
        for item in self.items.iter_mut().filter(|item| item.busy()) {
            item.state = State::Stopped;
        }
        self.message = Some("Stopped. If Google had already finished, it may still be charged".into());
    }

    // ---------------------------------------------------------------- screens

    /// The screens that fill everything below the header on their own: how to get a key, and
    /// the one to add files on. Nothing if the list, the tools and the picture are shown instead,
    /// as in the other modes.
    pub fn alone(&mut self, ui: &mut Ui) -> Option<Wishes> {
        let board = Frame::new().fill(look(ui).board);
        let mut wishes = Wishes::default();
        // Without a key the rest of Touch-up still works; the AI panel asks for one.
        if self.guide_open {
            egui::CentralPanel::default().frame(board).show(ui, |ui| self.guide(ui));
            return Some(wishes);
        }
        if self.items.is_empty() {
            egui::CentralPanel::default().frame(board).show(ui, |ui| self.welcome(ui, &mut wishes));
            return Some(wishes);
        }
        None
    }

    /// The picture, and the question before a file is sent.
    pub fn preview_and_ask(&mut self, ui: &mut Ui, settings: &Settings, checkers: &mut Checkers) {
        self.preview(ui, settings, checkers);
        self.ask_to_send(ui);
    }

    /// For the right of the header, from right to left, and its middle.
    pub fn header(&mut self, right: &mut Ui, whole: &mut Ui, backdrop: &mut Backdrop) {
        if self.guide_open {
            return;
        }
        let size = self.sheet_size();
        view_buttons(right, &mut self.view, size);
        look::backdrop_controls(right, backdrop);
        if right.button("API key").on_hover_text("Change or forget the Google API key").clicked() {
            (self.guide_open, self.guide) = (true, Guide::default());
        }
        let made = self.selected.as_ref().is_some_and(|s| self.items.iter().any(|item| &item.path == s && item.of.is_some()));
        let both = made && self.selected.as_ref().and_then(|s| self.pair_of(s)).is_some();
        let space = whole.max_rect();
        let place = Rect::from_center_size(space.center(), vec2(240.0, space.height()));
        let middle = &mut whole.new_child(UiBuilder::new().max_rect(place).layout(Layout::left_to_right(Align::Center)));
        let hint = format!("Shows the original for as long as you hold this. Or hold {} on the picture", self.before_key.name());
        let button = middle.add_enabled_ui(both, |ui| look::choice(ui, "Hold for before", self.before_held)).inner;
        let button = button.on_hover_text(hint).on_disabled_hover_text("For a new file the AI has made. Click it in the list");
        self.before_held = both && button.is_pointer_button_down_on();
        if matches!(self.before_key, Hold::Key(_)) {
            middle.label(RichText::new(self.before_key.name()).weak());
        }
    }

    fn welcome(&mut self, ui: &mut Ui, wishes: &mut Wishes) {
        let look = look(ui);
        let space = ui.max_rect();
        let sheet = Rect::from_center_size(space.center(), vec2(560.0, 400.0).min(space.size() - vec2(100.0, 100.0)));
        let sheet = Rect::from_min_max(sheet.min.round(), sheet.max.round());
        ui.painter().rect_filled(sheet, 0.0, look.panel);
        look::crop_marks(ui.painter(), sheet, look.marks);
        ui.scope_builder(UiBuilder::new().max_rect(sheet.shrink(30.0)).layout(Layout::top_down(Align::Center)), |ui| {
            ui.add_space((sheet.height() - 300.0).max(0.0) / 2.0);
            ui.label(bold("Drop your images here", 22.0));
            ui.add_space(2.0);
            let about = "Logos to clean up with Google's image AI, turn into vectors or give an outline.";
            ui.add(Label::new(RichText::new(about).weak()).wrap());
            ui.add_space(18.0);
            wishes.choose = ui.add(primary(ui, "Choose files").min_size(vec2(180.0, 42.0))).clicked();
            ui.add_space(2.0);
            wishes.paste = ui.add(Button::new("Paste").min_size(vec2(180.0, 34.0))).on_hover_text(PASTE_HINT).clicked();
            ui.add_space(14.0);
            let spent = gemini::kroner(self.prefs.today());
            ui.label(RichText::new(format!("Spent today: {spent} of {}", gemini::kroner(self.prefs.limit))).weak());
            if ui.add(Button::new("API key").frame(false)).clicked() {
                (self.guide_open, self.guide) = (true, Guide::default());
            }
        });
    }

    /// How to get a key, what is sent, and where the key is kept.
    fn guide(&mut self, ui: &mut Ui) {
        let look = look(ui);
        let space = ui.max_rect();
        let wide = 620.0f32.min(space.width() - 60.0);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(30.0);
            let left = ((space.width() - wide) / 2.0).max(10.0);
            ui.horizontal(|ui| {
                ui.add_space(left);
                let frame = Frame::new().fill(look.panel).stroke(Stroke::new(1.0, look.line)).inner_margin(Margin::same(28));
                let card = frame.show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(wide - 56.0);
                        self.guide_inside(ui);
                    });
                });
                look::crop_marks(ui.painter(), card.response.rect, look.marks);
            });
            ui.add_space(40.0);
        });
    }

    fn guide_inside(&mut self, ui: &mut Ui) {
        let before = self.prefs.clone();
        let look = look(ui);
        ui.spacing_mut().item_spacing.y = 8.0;
        let title = if self.has_key { "Your Google API key" } else { "Connect to Google's image AI" };
        ui.label(bold(title, 22.0));
        let about = "AI clean-up uses Nano Banana 3, Google's image model. You need your own API key from Google. \
                     Getting one takes about five minutes, once.";
        ui.add(Label::new(RichText::new(about).weak()).wrap());
        ui.add_space(4.0);

        // What is sent, said plainly.
        let notice = Frame::new().fill(look.chosen).inner_margin(Margin { left: 14, right: 12, top: 10, bottom: 10 });
        let shown = notice.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(bold("What is sent to Google", 13.5));
            let text = "Each image you choose to send goes to Google's servers in the USA. So does the text of each mail \
                        you drop in, with its subject, sender, date and the names of its files, for the summary. That can be \
                        turned off in the mail window, under What to show. \
                        Bleed Maker asks Google not to keep the images. On a paid key, Google says it doesn't use your \
                        images to improve its products. Only send artwork the customer is happy for you to send. \
                        What comes back has Google's invisible SynthID watermark.";
            ui.add(Label::new(text).wrap());
        });
        let edge = Rect::from_min_size(shown.response.rect.min, vec2(3.0, shown.response.rect.height()));
        ui.painter().rect_filled(edge, 0.0, look.accent);
        ui.add_space(6.0);

        if !self.has_key {
            let step = |ui: &mut Ui, number: &str, text: &str| {
                ui.horizontal_top(|ui| {
                    let (place, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
                    ui.painter().circle_filled(place.center(), 11.0, look.accent);
                    let font = egui::FontId::proportional(13.0);
                    ui.painter().text(place.center(), egui::Align2::CENTER_CENTER, number, font, look.on_accent);
                    ui.add(Label::new(text).wrap());
                });
            };
            step(ui, "1", "Open Google AI Studio and sign in with a Google account.");
            ui.horizontal(|ui| {
                ui.add_space(32.0);
                if ui.button("Open Google AI Studio").on_hover_text(KEY_PAGE).clicked() {
                    open_web_page(KEY_PAGE);
                }
            });
            step(ui, "2", "Press Create API key. Choose a project, or let it make a new one.");
            step(
                ui,
                "3",
                "Set up billing for that project. Nano Banana 3 has no free use, and Google asks you to pay at least \
                 $5 (about 50 kr) in advance. Removing a background at 2K costs about 0,61 kr.",
            );
            step(ui, "4", "Copy the key, and paste it here.");
        } else {
            ui.label("A key is saved. To use another one, paste it here.");
        }

        ui.horizontal(|ui| {
            ui.add_space(if self.has_key { 0.0 } else { 32.0 });
            let field = TextEdit::singleline(&mut self.guide.key).password(true).hint_text("Paste your API key").desired_width(300.0);
            let field = ui.add(field);
            field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "API key"));
            if field.changed() {
                (self.guide.tested, self.guide.problem) = (None, None);
            }
            if ui.button("Paste").clicked()
                && let Ok(text) = arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text())
            {
                self.guide.key = text.trim().to_string();
                (self.guide.tested, self.guide.problem) = (None, None);
            }
        });
        if self.photocraft && !self.has_key {
            ui.horizontal(|ui| {
                ui.add_space(32.0);
                let button = ui.button("Use the key PhotoCraft has").on_hover_text("PhotoCraft already has a key on this PC. Bleed Maker keeps its own copy");
                if button.clicked() {
                    match ai_key::copy_from_photocraft() {
                        Ok(()) => (self.has_key, self.guide_open, self.guide) = (true, false, Guide::default()),
                        Err(why) => self.guide.problem = Some(why),
                    }
                }
            });
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            tick(ui, &mut self.prefs.ask_each, "Ask before each file is sent");
        });
        ui.horizontal(|ui| {
            ui.label("Stop at");
            let field = ui.add(DragValue::new(&mut self.prefs.limit).range(0.0..=1000.0).speed(1.0).max_decimals(0).suffix(" kr"));
            field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, "Daily limit in kroner"));
            ui.label("a day");
        });

        let typed = self.guide.key.trim().to_string();
        let key = if typed.is_empty() { ai_key::saved().unwrap_or_default() } else { typed.clone() };
        match (&self.guide.tested, &self.guide.problem) {
            (_, Some(why)) | (Some(Err(why)), _) => {
                ui.colored_label(warning_colour(ui), why);
            }
            (Some(Ok(())), _) => {
                ui.colored_label(good_colour(ui), "The key works");
            }
            _ => {}
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let can_test = ai_key::is_valid(&key) && !self.guide.testing;
            let test = ui.add_enabled(can_test, Button::new(if self.guide.testing { "Testing…" } else { "Test key" }));
            if test.on_hover_text("Asks Google whether the key works. This costs nothing").clicked() {
                (self.guide.testing, self.guide.tested) = (true, None);
                let _ = self.opener.send(Command::TestKey(key.clone()));
            }
            if self.has_key {
                if ui.button("Forget key").on_hover_text("Deletes Bleed Maker's copy from Windows Credential Manager").clicked() {
                    ai_key::forget();
                    (self.has_key, self.guide) = (false, Guide::default());
                }
                if ui.button("Close").clicked() {
                    (self.guide_open, self.guide) = (false, Guide::default());
                }
            } else if ui.button("Not now").on_hover_text("Vectors and outlines work without a key").clicked() {
                (self.guide_open, self.guide) = (false, Guide::default());
            }
            let save = ui.add_enabled(!typed.is_empty(), primary(ui, "Save key").min_size(vec2(110.0, 0.0)));
            if save.clicked() {
                match ai_key::save(&typed) {
                    Ok(()) => (self.has_key, self.guide_open, self.guide) = (true, false, Guide::default()),
                    Err(why) => self.guide.problem = Some(why),
                }
            }
        });
        ui.add_space(2.0);
        let kept = "The key is kept in Windows Credential Manager, on this PC only. It is never put in the settings file.";
        ui.add(Label::new(RichText::new(kept).small().weak()).wrap());
        if self.guide.testing {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        if self.prefs != before {
            self.prefs.save_to(&self.prefs_at);
        }
    }

    /// The files, with what is happening to each.
    pub fn side(&mut self, ui: &mut Ui, backdrop: Backdrop) -> Wishes {
        let [choose, paste] = add_buttons(ui);
        let mut wishes = Wishes { choose, paste, ..Wishes::default() };
        let done = self.items.iter().filter(|item| item.of.is_some()).count();
        let originals = self.items.len() - done;
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), Layout::left_to_right(Align::Center), |ui| {
            let count = match (originals, done) {
                (1, 0) => "1 image".to_string(),
                (n, 0) => format!("{n} images"),
                (n, d) => format!("{n} {} · {d} new", if n == 1 { "image" } else { "images" }),
            };
            ui.label(RichText::new(if self.clearing { format!("Clear {count}?") } else { count }).weak());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.clearing {
                    if ui.button("Cancel").clicked() {
                        self.clearing = false;
                    }
                    if ui.add(primary(ui, "Yes, clear")).clicked() {
                        (self.items, self.selected, self.clearing) = (Vec::new(), None, false);
                    }
                } else {
                    ui.visuals_mut().widgets.inactive.fg_stroke.color = look(ui).soft;
                    let button = ui.add_enabled(!self.busy(), Button::new("Clear files").frame(false));
                    let about = "Empties this list. Nothing is deleted from your computer";
                    self.clearing = button.on_hover_text(about).clicked();
                }
            });
        });

        let room = (ui.available_height() - 44.0).max(60.0);
        let (mut picked, mut menu) = (None, None);
        ScrollArea::vertical().max_height(room).auto_shrink([false, false]).show(ui, |ui| {
            for item in &self.items {
                let chosen = self.selected.as_ref() == Some(&item.path);
                let row = row(ui, item, chosen, backdrop);
                if row.clicked() {
                    picked = Some(item.path.clone());
                }
                row.context_menu(|ui| menu = file_menu(ui, item, self.busy(), self.selected.as_deref()).or(menu.take()));
                // Dragged to another tab, it is used there.
                if row.drag_started() && !matches!(item.state, State::Unreadable(_) | State::Opening) {
                    crate::parts::start_dragging(ui, vec![item.path.clone()], Mode::Ai);
                }
            }
        });
        if let Some((files, mode)) = crate::parts::dragged_out(ui, Mode::Ai) {
            // The other tabs take the picture a vector was traced from, and trace it themselves.
            let files = files.into_iter().map(|file| if is_svg(&file) { file.with_extension("png") } else { file }).collect();
            wishes.moved = Some((files, mode));
        }
        if let Some(path) = picked {
            self.select(path);
        }
        match menu {
            Some(Menu::Send(path)) => self.send(vec![path]),
            Some(Menu::Remove(path)) => {
                self.items.retain(|item| item.path != path);
                if self.selected.as_ref() == Some(&path) {
                    self.selected = self.items.first().map(|item| item.path.clone());
                }
            }
            Some(Menu::Move(path, mode)) => wishes.moved = Some((vec![path], mode)),
            Some(Menu::Show(path)) => show_in_folder(&path),
            Some(Menu::Turn(path, how)) => self.turn(path, how),
            Some(Menu::Reference(path)) => self.use_as_reference(path),
            Some(Menu::ShowBeside(path)) => {
                // For this file, its original and what is made from them.
                let of = self.items.iter().find(|item| item.path == path).and_then(|item| item.of.clone());
                let files = std::iter::once(path.clone()).chain(of).collect();
                self.to_show.push((path, files));
            }
            None => {}
        }
        ui.add_space(6.0);
        let hint = "Right-click a file to turn it. Drag a file to Add bleed at the top, or right-click it, to use it there.";
        ui.add(Label::new(RichText::new(hint).small().weak()).wrap());
        wishes
    }

    /// What to do, how large, and what it costs.
    pub fn controls(&mut self, ui: &mut Ui) {
        if !self.has_key {
            ui.add(Label::new(RichText::new("Cleaning up with AI needs a key from Google. Vectors and outlines work without one.").weak()).wrap());
            ui.add_space(8.0);
            if ui.add(primary(ui, "Set up the Google key").min_size(vec2(ui.available_width(), 34.0))).clicked() {
                (self.guide_open, self.guide) = (true, Guide::default());
            }
            return;
        }
        let busy = self.busy();
        let before = self.prefs.clone();
        let rate = self.prefs.rate;
        let selected = self.selected.clone().filter(|path| self.has(path));
        let mut words = selected.as_deref().map(|path| self.words_of(path)).unwrap_or_default();
        let bottom = 206.0;
        let top = ui.available_rect_before_wrap();
        let upper = Rect::from_min_max(top.min, egui::pos2(top.max.x, (top.max.y - bottom).max(top.min.y + 60.0)));
        ui.scope_builder(UiBuilder::new().max_rect(upper), |ui| {
            scroll_controls(ui, |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    ui.label(RichText::new("What to do").small().weak());
                    for task in Task::ALL {
                        if task_button(ui, task, self.prefs.task == task).clicked() {
                            self.prefs.task = task;
                        }
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new("Size of the result").small().weak());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let about = "As many pixels as the file has. Google makes it at the next size up, and it is made smaller again";
                        if look::choice(ui, "Original", self.prefs.keep_size).on_hover_text(about).clicked() {
                            self.prefs.keep_size = true;
                        }
                        for size in Size::ALL {
                            let cost = gemini::kroner(gemini::estimate(self.prefs.task, size) * rate);
                            let cm = f64::from(size.pixels()) / 300.0 * 2.54;
                            let about = format!("About {cost} each. {} px on the long side, {cm:.0} cm at 300 dpi", size.pixels());
                            let chosen = self.prefs.size == size && !self.prefs.keep_size;
                            if look::choice(ui, size.name(), chosen).on_hover_text(about).clicked() {
                                (self.prefs.size, self.prefs.keep_size) = (size, false);
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.label(RichText::new("The text should read (optional)").small().weak());
                    // A field of its own for each file, so that Ctrl+Z doesn't bring back what another had.
                    let field = TextEdit::singleline(&mut words.reads).id_salt((&selected, "reads"));
                    let field = field.hint_text("Leave empty if there is no text").desired_width(f32::INFINITY);
                    ui.add_enabled(selected.is_some(), field).on_hover_text("Helps the AI spell blurry letters right");
                    ui.add_space(8.0);
                    let own = self.prefs.task == Task::Own;
                    let (name, written, hint, rows) = match own {
                        true => (
                            "What should the AI do with this file?",
                            &mut words.own,
                            "For example: Make the black outline smooth and the same thickness all the way round. Keep everything else the same.",
                            5,
                        ),
                        false => ("Anything else for this file? (optional)", &mut words.extra, "For example: Make the outline smooth and even", 2),
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).small().weak());
                        let recent = &mut self.prefs.recent[usize::from(own)];
                        if !recent.is_empty() && selected.is_some() {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.menu_button(RichText::new("Recent").small(), |ui| recent_menu(ui, recent, written))
                                    .response
                                    .on_hover_text("What you asked for lately, to use again");
                            });
                        }
                    });
                    let field = TextEdit::multiline(written).id_salt((&selected, own)).hint_text(hint).desired_rows(rows).desired_width(f32::INFINITY);
                    let about = "Only for the file on the screen. In English works best. Sent to Google with the picture";
                    ui.add_enabled(selected.is_some(), field).on_hover_text(about);
                    ui.add_enabled_ui(selected.is_some(), |ui| self.reference_controls(ui, &mut words.reference));
                    ui.add_space(8.0);
                    tick(ui, &mut self.prefs.ask_each, "Ask before each file is sent");
                    ui.horizontal(|ui| {
                        ui.label("Stop at");
                        ui.add(DragValue::new(&mut self.prefs.limit).range(0.0..=1000.0).speed(1.0).max_decimals(0).suffix(" kr"));
                        ui.label("a day");
                    });
                    if self.prefs.task == Task::Flat {
                        ui.add_space(4.0);
                        let text = "Best for simple, flat logos. Painted artwork with glows gets restyled. \
                                    The result is traced and saved as an SVG, with the picture beside it";
                        ui.add(Label::new(RichText::new(text).small().color(warning_colour(ui))).wrap());
                    }
                });
            });
        });

        let own = self.prefs.task == Task::Own;
        let written = !own || !words.own.trim().is_empty();
        if let Some(item) = selected.as_deref().and_then(|path| self.find(path)) {
            item.words = words;
        }

        // At the bottom: what it costs, and the button.
        let lower = Rect::from_min_max(egui::pos2(top.min.x, top.max.y - bottom + 8.0), top.max);
        ui.scope_builder(UiBuilder::new().max_rect(lower), |ui| {
            look::divider(ui);
            ui.add_space(6.0);
            let waiting = self.to_send();
            let count = waiting.len();
            let each = self.prefs.estimate();
            let line = |ui: &mut Ui, name: &str, value: String, strong: bool| {
                ui.horizontal(|ui| {
                    ui.label(if strong { RichText::new(name) } else { RichText::new(name).weak() });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(number(value)));
                });
            };
            line(ui, "Per image", format!("about {}", gemini::kroner(each)), false);
            line(ui, "Today", format!("{} of {}", gemini::kroner(self.prefs.today()), gemini::kroner(self.prefs.limit)), false);
            ui.add_space(4.0);
            let size = vec2(ui.available_width(), 34.0);
            // What is on its way, also here beside the button.
            for item in self.items.iter().filter(|item| item.busy()) {
                let (text, _) = state_text(ui, item);
                ui.add(Label::new(RichText::new(format!("{} · {text}", file_name(&item.path))).small().weak()).truncate());
                let (bar, _) = ui.allocate_exact_size(vec2(size.x, 4.0), Sense::hover());
                let part = match item.state {
                    State::Sending(since) => (1.0 - (-1.8 * since.elapsed().as_secs_f32() / usual_time(item.size)).exp()).min(0.95),
                    _ => 0.0,
                };
                let mut done = bar;
                done.set_width(bar.width() * part);
                ui.painter().rect_filled(bar, 2.0, look(ui).edge);
                ui.painter().rect_filled(done, 2.0, look(ui).accent);
                ui.ctx().request_repaint_after(Duration::from_millis(100));
                ui.add_space(4.0);
            }
            if busy {
                let sending = self.items.iter().filter(|item| item.busy()).count();
                let text = format!("Stop ({sending} left)");
                if ui.add(Button::new(text).min_size(size)).on_hover_text("Stops what is being sent").clicked() {
                    self.stop_all();
                }
            } else {
                // The file on screen, and only that one.
                let current = self.selected.clone().filter(|path| self.items.iter().any(|item| &item.path == path && item.can_send()));
                let current = current.filter(|_| written);
                let about = format!("Sends only the file you are looking at. About {}", gemini::kroner(each));
                let button = ui.add_enabled(current.is_some(), primary(ui, "Send this file to Google").min_size(size));
                let why = if written { "Choose a file on the left" } else { "Write what the AI should do first" };
                if button.on_hover_text(about).on_disabled_hover_text(why).clicked()
                    && let Some(path) = current
                {
                    self.send(vec![path]);
                }
                ui.add_space(2.0);
                let text = match count {
                    0 if own => "Send all with instructions".to_string(),
                    0 => "All are done".to_string(),
                    n => format!("Send all {n} · about {}", gemini::kroner(each * n as f64)),
                };
                let all = ui.add_enabled(count > 1, Button::new(text).min_size(vec2(size.x, 28.0)));
                let task = self.prefs.task.name().to_lowercase();
                let about = match own {
                    true => "Sends every file that has instructions, each with its own, unless that was done already".to_string(),
                    false => format!("Sends every file in the list that hasn't had {task} done yet"),
                };
                let done = match count {
                    0 if own => "Write what the AI should do with each file first".to_string(),
                    0 => format!("Every file has had {task} done. Use the button above to send one again"),
                    _ => "Only one file is waiting. Use the button above".to_string(),
                };
                if all.on_hover_text(about).on_disabled_hover_text(done).clicked() {
                    self.send(waiting);
                }
            }
            let hint = format!("Hold {} to see the original. The original is never changed.", self.before_key.name());
            ui.add(Label::new(RichText::new(hint).small().weak()).wrap());
        });
        if self.prefs != before {
            self.prefs.save_to(&self.prefs_at);
        }
    }

    /// The size of what is shown: the new file if there is one, else the original.
    fn sheet_size(&self) -> Option<egui::Vec2> {
        let selected = self.selected.as_ref()?;
        let item = self.items.iter().find(|item| &item.path == selected)?;
        let after = if item.of.is_some() { Some(item) } else { item.made.as_ref().and_then(|m| self.items.iter().find(|i| &i.path == m)) };
        let (w, h) = after.or(Some(item))?.size?;
        Some(vec2(w as f32, h as f32))
    }

    fn preview(&mut self, ui: &mut Ui, settings: &Settings, checkers: &mut Checkers) {
        let (canvas, below) = Canvas::board(ui);
        let Some(selected) = self.selected.clone() else {
            status_line(ui, below, |_| {});
            return canvas.say(ui, "Choose a file on the left");
        };
        let pair = self.pair_of(&selected);
        let at = |path: &Path| self.items.iter().position(|item| item.path == path);
        let Some(me) = at(&selected) else { return };
        let (before, after) = match (&self.items[me].of, pair.as_deref().and_then(at)) {
            (Some(_), Some(original)) => (Some(original), Some(me)),
            (None, Some(made)) => (Some(me), Some(made)),
            _ => (Some(me), None),
        };
        self.before_key = settings.before;
        let held = self.before_held || canvas.held(ui, settings.before);
        // The original when that is what was clicked, and the new one held to see the original.
        let original = after.is_none() || held || self.items[me].of.is_none();
        let say = self.status(ui, me, before, after, original);
        status_line(ui, below, |ui| {
            for (text, colour) in say {
                let text = RichText::new(text);
                ui.add(Label::new(match colour {
                    Some(colour) => text.color(colour),
                    None => text.weak(),
                }).truncate());
            }
        });

        let shown_item = if original { before } else { after };
        let sheet_item = after.or(before);
        let Some(sheet) = sheet_item.and_then(|i| self.items[i].size).map(|(w, h)| vec2(w as f32, h as f32)) else {
            return canvas.say(ui, if matches!(self.items[me].state, State::Unreadable(_)) { "This file can't be opened" } else { "Opening…" });
        };
        let spot = canvas.look(ui, &mut self.view, sheet, 64.0, true);
        canvas.marks(ui, spot, Rect::from_min_size(Pos2::ZERO, sheet), "");
        let painter = canvas.painter(ui, checkers, sheet, spot);
        // Each picture fills the whole sheet, at its own scale.
        let draw = |item: &mut Item, painter: &egui::Painter| {
            let (Some(picture), Some((w, _))) = (&mut item.picture, item.size) else { return };
            let times = sheet.x / w as f32;
            picture.draw(painter, spot.centre, spot.middle / times, spot.zoom * times);
        };
        if let Some(i) = shown_item {
            self.draw_ring(ui, &selected, i, sheet, spot, &painter);
            draw(&mut self.items[i], &painter);
            canvas.show_cursor(CursorIcon::Grab);
        }
        self.turn_buttons(ui, canvas.space);
        if self.items.iter().any(|item| matches!(item.state, State::Sending(_) | State::Waiting(..))) {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    /// The outline the file on the screen has, under its picture.
    fn draw_ring(&mut self, ui: &Ui, file: &Path, shown: usize, sheet: egui::Vec2, spot: crate::parts::Spot, painter: &egui::Painter) {
        let Some(ring) = crate::ring::of(file) else { return };
        let item = &self.items[shown];
        let Some(picture) = &item.picture else { return };
        let photo = picture.preview();
        let (wide, pixels) = photo.smaller(1_500_000);
        let key = (item.path.clone(), ring, wide);
        if self.ring_shown.as_ref().is_none_or(|(was, ..)| *was != key) {
            // At most as many pixels as on the screen is plenty.
            let times = sheet.x / wide as f32;
            self.ring_shown = crate::ring::alone(wide, pixels, &ring, times).map(|(image, place)| {
                let texture = ui.ctx().load_texture("outline", image, egui::TextureOptions::LINEAR);
                (key, texture, place)
            });
        }
        let Some((_, texture, [left, top, right, bottom])) = &self.ring_shown else { return };
        let (scale, times) = (ui.ctx().pixels_per_point(), sheet.x / wide as f32);
        let corner = |x: f32, y: f32| spot.in_window(vec2(x, y) * times, scale);
        let place = Rect::from_min_max(corner(*left, *top), corner(*right, *bottom));
        let whole = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
        painter.image(texture.id(), place, whole, egui::Color32::WHITE);
    }

    /// Turn left, Turn right and Flip, in the lower right corner of the picture, for photos
    /// taken sideways or mirrored, before they are sent.
    fn turn_buttons(&mut self, ui: &Ui, space: Rect) {
        let turnable = self.items.iter().find(|item| Some(&item.path) == self.selected.as_ref()).filter(|item| {
            !item.busy() && !is_svg(&item.path) && !matches!(item.state, State::Unreadable(_) | State::Opening) && !self.turning.contains(&item.path)
        });
        let Some(path) = turnable.map(|item| item.path.clone()) else { return };
        let place = egui::Area::new(egui::Id::unique("turn buttons")).pivot(egui::Align2::RIGHT_BOTTOM);
        let place = place.fixed_pos(space.right_bottom() + vec2(-12.0, -12.0)).constrain_to(space);
        let clicked = place
            .show(ui.ctx(), |ui| {
                ui.horizontal(|ui| {
                    let mut clicked = None;
                    for (how, name, about) in [
                        (Turn::Left, "Turn left", "Turns the picture a quarter to the left, in a copy of the file"),
                        (Turn::Right, "Turn right", "Turns the picture a quarter to the right, in a copy of the file"),
                        (Turn::Flip, "Flip", "Flips the picture as in a mirror, in a copy of the file"),
                    ] {
                        if ui.add(Button::new(name).min_size(vec2(0.0, 30.0))).on_hover_text(about).clicked() {
                            clicked = Some(how);
                        }
                    }
                    clicked
                })
                .inner
            })
            .inner;
        if let Some(how) = clicked {
            self.turn(path, how);
        }
    }

    /// The line below the picture: what is shown, and what the AI did.
    fn status(&self, ui: &Ui, me: usize, before: Option<usize>, after: Option<usize>, original: bool) -> Vec<(String, Option<egui::Color32>)> {
        let size = |i: Option<usize>| i.and_then(|i| self.items[i].size).map(|(w, h)| format!("{w} × {h} px"));
        let mut say = Vec::new();
        let item = &self.items[me];
        if let State::Failed(why) | State::Unreadable(why) = &item.state {
            say.push((why.clone(), Some(warning_colour(ui))));
            return say;
        }
        let on_paper = |i: usize| self.items[i].size.map(|(w, h)| format!("{:.0} × {:.0} mm", f64::from(w) / 300.0 * 25.4, f64::from(h) / 300.0 * 25.4));
        match after {
            Some(a) if !original && is_svg(&self.items[a].path) => {
                say.push((format!("Vector, saved as SVG · {}", on_paper(a).unwrap_or_default()), None));
            }
            Some(a) if !original => say.push((format!("After · {}", size(Some(a)).unwrap_or_default()), None)),
            _ => say.push((format!("Before · {}", size(before).unwrap_or_default()), None)),
        }
        if let Some(a) = after {
            let made = &self.items[a];
            if let (Some(task), Some(kr)) = (made.task, made.cost) {
                say.push((format!("{} · {}", task.name(), gemini::kroner(kr)), None));
            }
            if let Some(changed) = made.changed {
                let text = match changed > CHANGED_A_LOT {
                    true => (format!("Changed a lot ({changed:.0} %): check the shapes and letters"), Some(warning_colour(ui))),
                    false => (format!("Shape check: {:.0} % the same as the original", 100.0 - changed), Some(good_colour(ui))),
                };
                say.push(text);
            }
        }
        say
    }

    /// Asks before a file is sent, if that was chosen.
    fn ask_to_send(&mut self, ui: &Ui) {
        let Some(first) = self.asking.first().cloned() else { return };
        let look = look(ui);
        let frame = Frame::new().fill(look.header).stroke(Stroke::new(1.0, look.edge)).inner_margin(Margin::same(20));
        let count = self.asking.len();
        let each = gemini::kroner(self.prefs.estimate());
        let what = format!("{} · {} · about {each}", self.prefs.task.name(), self.prefs.size.name());
        let thumb = self.items.iter().find(|item| item.path == first).and_then(|item| item.thumb.as_ref());
        let mut answer = None;
        let shown = Modal::new(egui::Id::unique("ai ask to send")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width(420.0);
            ui.label(bold("Send this image to Google?", 16.0));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let (place, _) = ui.allocate_exact_size(vec2(64.0, 48.0), Sense::hover());
                if let Some(thumb) = thumb {
                    let size = thumb.size() * (place.width() / thumb.size().x).min(place.height() / thumb.size().y);
                    let place = Rect::from_center_size(place.center(), size);
                    let whole = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
                    ui.painter().image(thumb.texture(ui.ctx()).id(), place, whole, egui::Color32::WHITE);
                }
                ui.vertical(|ui| {
                    ui.add(Label::new(file_name(&first)).truncate());
                    ui.label(RichText::new(what).small().weak());
                });
            });
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(primary(ui, "Send").min_size(vec2(80.0, 0.0))).clicked() {
                    answer = Some(1);
                }
                if count > 1 && ui.button(format!("Send all {count}")).clicked() {
                    answer = Some(count);
                }
                if ui.button("Don't send").clicked() {
                    answer = Some(0);
                }
            });
        });
        if shown.should_close() && answer.is_none() {
            // Escape or a click outside sends none of them.
            self.asking.clear();
            return;
        }
        match answer {
            Some(0) => {
                self.asking.remove(0);
            }
            Some(n) => {
                let these: Vec<PathBuf> = self.asking.drain(..n.min(count)).collect();
                these.into_iter().for_each(|path| self.queue(path));
            }
            None => {}
        }
    }
}

// ----------------------------------------------------------------- list parts

enum Menu {
    Send(PathBuf),
    Remove(PathBuf),
    Move(PathBuf, Mode),
    Show(PathBuf),
    Turn(PathBuf, Turn),
    Reference(PathBuf),
    ShowBeside(PathBuf),
}

/// What was asked for lately. Clicking one writes it for the file on the screen.
fn recent_menu(ui: &mut Ui, recent: &mut Vec<String>, written: &mut String) {
    const LONGEST: usize = 46;
    ui.set_min_width(260.0);
    for words in recent.iter() {
        let short = match words.chars().count() > LONGEST {
            true => format!("{}…", words.chars().take(LONGEST).collect::<String>().trim_end()),
            false => words.clone(),
        };
        if ui.button(short).on_hover_text(words).clicked() {
            written.clone_from(words);
            ui.close();
        }
    }
    ui.separator();
    if ui.button("Forget these").clicked() {
        recent.clear();
        ui.close();
    }
}

fn file_menu(ui: &mut Ui, item: &Item, busy: bool, on_screen: Option<&Path>) -> Option<Menu> {
    ui.set_min_width(200.0);
    let mut picked = None;
    let usable = !matches!(item.state, State::Unreadable(_) | State::Opening);
    if item.of.is_none() {
        let text = if item.state == State::Done { "Send again to Google" } else { "Send only this to Google" };
        if ui.add_enabled(usable && !item.busy(), Button::new(text)).clicked() {
            picked = Some(Menu::Send(item.path.clone()));
        }
    }
    if ui.button("Show in folder").clicked() {
        picked = Some(Menu::Show(item.path.clone()));
    }
    ui.separator();
    // Photos taken sideways are turned before they are sent.
    let turnable = usable && !item.busy() && !is_svg(&item.path);
    for (how, name) in [(Turn::Left, "Turn left"), (Turn::Right, "Turn right"), (Turn::Flip, "Flip, as in a mirror")] {
        if ui.add_enabled(turnable, Button::new(name)).clicked() {
            picked = Some(Menu::Turn(item.path.clone(), how));
        }
    }
    let other = on_screen.filter(|path| *path != item.path);
    let button = ui.add_enabled(usable && other.is_some(), Button::new("Use as reference picture"));
    let about = format!("Sent along with {}, the file on the screen, to show what is wanted", other.map(file_name).unwrap_or_default());
    if button.on_hover_text(about).on_disabled_hover_text("Click the file it is for first, then right-click this one").clicked() {
        picked = Some(Menu::Reference(item.path.clone()));
    }
    if ui.add_enabled(usable, Button::new("Show as a reference")).on_hover_text("In a window beside your work, while this file or one made from it is on screen").clicked() {
        picked = Some(Menu::ShowBeside(item.path.clone()));
    }
    ui.separator();
    // Add bleed sorts files by their alignment marks itself.
    for (mode, name) in Mode::ALL.into_iter().filter(|(mode, _)| *mode == Mode::Bleed) {
        if ui.add_enabled(usable, Button::new(format!("Use in {name}"))).clicked() {
            // The other modes take the picture a vector was traced from, and trace it themselves.
            let file = if is_svg(&item.path) { item.path.with_extension("png") } else { item.path.clone() };
            crate::ring::pass_on(&item.path, &file);
            picked = Some(Menu::Move(file, mode));
        }
    }
    ui.separator();
    if ui.add_enabled(!item.busy() || !busy, Button::new("Remove from the list")).clicked() {
        picked = Some(Menu::Remove(item.path.clone()));
    }
    if picked.is_some() {
        ui.close();
    }
    picked
}

/// How long a request usually takes, in seconds.
fn usual_time(size: Option<(u32, u32)>) -> f32 {
    match size.map_or(0, |(w, h)| w.max(h)) {
        0..=2400 => 25.0,
        _ => 40.0,
    }
}

fn minutes(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// What is happening to a file, and in what colour.
fn state_text(ui: &Ui, item: &Item) -> (String, Option<egui::Color32>) {
    match &item.state {
        State::Opening => ("Opening…".into(), None),
        State::Ready if item.of.is_some() => {
            let size = item.size.map(|(w, h)| format!(" · {w} × {h}")).unwrap_or_default();
            let cost = item.cost.map(|kr| format!(" · {}", gemini::kroner(kr))).unwrap_or_default();
            (format!("New file{size}{cost}"), None)
        }
        State::Ready => ("Ready to send".into(), None),
        State::Unreadable(why) | State::Failed(why) => (why.clone(), Some(warning_colour(ui))),
        State::Queued => ("Waiting to be sent".into(), None),
        State::Sending(since) => (format!("Sending to Google… {}", minutes(since.elapsed().as_secs())), None),
        State::Waiting(why, until) => {
            let left = until.saturating_duration_since(Instant::now()).as_secs() + 1;
            (format!("{} in {left} s", why.trim_end_matches('.')), None)
        }
        State::Done => ("Done. The new file is below".into(), Some(good_colour(ui))),
        State::Stopped => ("Stopped, not sent".into(), None),
    }
}

/// Room for the picture of a file, and where the text beside it starts.
const THUMB: egui::Vec2 = vec2(48.0, 40.0);
const TEXT: f32 = 62.0;
/// How far a new file is indented under its original.
const INDENT: f32 = 14.0;

fn row(ui: &mut Ui, item: &Item, chosen: bool, backdrop: Backdrop) -> egui::Response {
    let look = look(ui);
    let fill = if chosen { ui.visuals().faint_bg_color } else { egui::Color32::TRANSPARENT };
    let indent = if item.of.is_some() { INDENT } else { 0.0 };
    let margin = Margin { left: (TEXT + indent) as i8, right: 8, top: 8, bottom: 9 };
    let frame = Frame::new().fill(fill).corner_radius(2).inner_margin(margin);
    let (text, colour) = state_text(ui, item);
    let shown = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.horizontal(|ui| {
            if item.of.is_some() {
                let tag = RichText::new(" NEW ").small().color(look.on_accent).background_color(look.accent);
                ui.add(Label::new(tag).selectable(false));
            }
            ui.add(Label::new(file_name(&item.path)).truncate().selectable(false));
        });
        let text = RichText::new(text).small();
        let text = match colour {
            Some(colour) => text.color(colour),
            None => text.weak(),
        };
        ui.add(Label::new(text).wrap().selectable(false));
    });
    let place = shown.response.rect;
    // The picture on the left.
    let room = Rect::from_center_size(place.left_top() + vec2(6.0 + indent + THUMB.x / 2.0, 26.0), THUMB);
    let size = match &item.thumb {
        Some(thumb) => thumb.size() * (room.width() / thumb.size().x).min(room.height() / thumb.size().y),
        None => vec2(40.0, 28.0),
    };
    let picture = Rect::from_center_size(room.center(), size);
    if let Some(thumb) = &item.thumb {
        ui.painter().rect_filled(picture, 0.0, look::flat_backdrop(backdrop));
        let whole = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
        ui.painter().image(thumb.texture(ui.ctx()).id(), picture, whole, egui::Color32::WHITE);
    }
    let line = Stroke::new(1.0, if chosen { look.accent } else { look.edge });
    ui.painter().rect_stroke(picture, 0.0, line, egui::StrokeKind::Outside);
    // A bar along the bottom while it is on its way.
    if let State::Sending(since) = item.state {
        let part = 1.0 - (-1.8 * since.elapsed().as_secs_f32() / usual_time(item.size)).exp();
        let bar = Rect::from_min_max(egui::pos2(place.left() + TEXT, place.bottom() - 5.0), egui::pos2(place.right() - 8.0, place.bottom() - 3.0));
        let mut done = bar;
        done.set_width(bar.width() * part.min(0.95));
        ui.painter().rect_filled(bar, 0.0, look.edge);
        ui.painter().rect_filled(done, 0.0, look.accent);
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    if matches!(item.state, State::Waiting(..)) {
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
    let row = shown.response.interact(Sense::click_and_drag()).on_hover_text(item.path.display().to_string());
    row.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, chosen, file_name(&item.path)));
    row
}

/// One of the things to do: its name, and below it what it gives.
fn task_button(ui: &mut Ui, task: Task, chosen: bool) -> egui::Response {
    let look = look(ui);
    let mut job = egui::text::LayoutJob::default();
    let ink = ui.visuals().text_color();
    job.append(task.name(), 0.0, egui::TextFormat::simple(egui::FontId::proportional(13.5), ink));
    let soft = if chosen { ink.gamma_multiply(0.8) } else { look.soft };
    job.append(&format!("\n{}", task.about()), 0.0, egui::TextFormat::simple(egui::FontId::proportional(11.5), soft));
    ui.scope(|ui| {
        if chosen {
            let accent = Stroke::new(1.0, look.accent);
            let widgets = &mut ui.visuals_mut().widgets;
            (widgets.inactive.bg_stroke, widgets.hovered.bg_stroke) = (accent, accent);
        }
        let button = Button::selectable(chosen, job).frame_when_inactive(true).min_size(vec2(ui.available_width(), 0.0));
        ui.add(button.wrap_mode(egui::TextWrapMode::Wrap))
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_worker::tests::{answer_with, made_up_logo, pretend};

    #[test]
    fn prefs_survive_a_round_trip() {
        let prefs = Prefs { task: Task::Own, size: Size::Four, ask_each: false, limit: 35.0, spent: 1.23, recent: [vec![], vec!["Make it = even".into(), "b".into()]], ..Prefs::default() };
        assert_eq!(Prefs::parse(&prefs.to_text()), prefs);
        assert!(!prefs.to_text().to_lowercase().contains("key="));
        assert_eq!(Prefs::parse("rate=nonsense\nlimit=-3"), Prefs::default());
        // The newest is first, once, and there are never too many.
        let mut prefs = prefs;
        prefs.remember(true, " b ");
        prefs.remember(true, "  ");
        assert_eq!(prefs.recent[1], ["b", "Make it = even"]);
        (0..20).for_each(|n| prefs.remember(false, &format!("line {n}\nand more")));
        assert_eq!((prefs.recent[0].len(), prefs.recent[0][0].as_str()), (RECENT, "line 19 and more"));
    }

    #[test]
    fn a_logo_from_another_tab_comes_back_there() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-ai-part-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("part 2 for AI.png");
        made_up_logo(&file, (240, 160));
        let back = image::RgbaImage::from_pixel(480, 320, image::Rgba([20, 30, 210, 255]));
        let google = pretend(vec![(200, answer_with(&back))], Duration::from_millis(50));
        let ctx = egui::Context::default();
        let setup = Setup { server: google.server.clone(), key: Some("made-up-key-for-tests-0000000000".into()) };
        let mut mode = AiMode::with(&ctx, setup, true, folder.join("ai.txt"));
        mode.prefs = Prefs { ask_each: true, rate: 10.0, rate_day: today(), task: Task::Upscale, ..Prefs::default() };
        mode.send_part(file.clone(), Size::Two).unwrap();
        let mut done = Vec::new();
        for _ in 0..1000 {
            mode.work();
            done.extend(mode.take_parts());
            if !done.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(done.len(), 1, "it never finished");
        let (sent, made) = done.pop().unwrap();
        assert_eq!(sent, file);
        let made = made.unwrap();
        assert!(made.file_name().unwrap().to_string_lossy().contains("AI clean, no background"), "{made:?}");
        assert_eq!(image::open(&made).unwrap().width(), 480);
        // Cleaned up without its background, whatever is chosen here, and at the size asked.
        let asked = google.asked.lock().unwrap();
        assert!(asked[0].1.contains("\"image_size\":\"2K\""), "{}", &asked[0].1[..200]);
        assert!(asked[0].1.contains("transparent"));
        drop(asked);
        // Nothing is sent without a key.
        mode.has_key = false;
        assert!(mode.send_part(file, Size::One).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_reference_picture_goes_along_but_is_not_sent_itself() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-ai-reference-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let [file, other, reference] = ["logo.png", "other.png", "old sign.png"].map(|name| folder.join(name));
        made_up_logo(&file, (240, 160));
        made_up_logo(&other, (240, 160));
        made_up_logo(&reference, (2400, 1600));
        let back = image::RgbaImage::from_pixel(480, 320, image::Rgba([20, 30, 210, 255]));
        let google = pretend(vec![(200, answer_with(&back)), (200, answer_with(&back))], Duration::from_millis(20));
        let ctx = egui::Context::default();
        let setup = Setup { server: google.server.clone(), key: Some("made-up-key-for-tests-0000000000".into()) };
        let mut mode = AiMode::with(&ctx, setup, true, folder.join("ai.txt"));
        mode.prefs = Prefs { ask_each: false, rate: 10.0, rate_day: today(), ..Prefs::default() };
        mode.add(vec![file.clone(), other.clone(), reference.clone()]);
        assert_eq!(mode.selected(), Some(&*file));
        // It can't be the one of itself.
        mode.use_as_reference(file.clone());
        assert_eq!(mode.words_of(&file), Words::default());
        mode.use_as_reference(reference.clone());
        for _ in 0..1000 {
            mode.work();
            if mode.items.iter().all(|item| item.state == State::Ready) && mode.references.iter().all(|(_, thumb)| thumb.is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(mode.references.len(), 1);
        assert_eq!(mode.to_send(), vec![file.clone(), other.clone()], "the reference is not sent on its own");
        mode.send(mode.to_send());
        for _ in 0..1000 {
            mode.work();
            if mode.items.len() == 5 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let asked = google.asked.lock().unwrap();
        let sent: serde_json::Value = serde_json::from_str(&asked[0].1).unwrap();
        assert_eq!(sent["input"][1]["type"], "image", "the reference goes second");
        // Only along with the file it is for.
        let without: serde_json::Value = serde_json::from_str(&asked[1].1).unwrap();
        assert_eq!(without["input"].as_array().unwrap().iter().filter(|part| part["type"] == "image").count(), 1);
        // Made small, as it only shows what is wanted.
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.decode(sent["input"][1]["data"].as_str().unwrap()).unwrap();
        assert_eq!(image::load_from_memory(&data).unwrap().width(), 1024);
        drop(asked);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn each_file_has_its_own_instructions() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-ai-words-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let [one, two, bare] = ["one.png", "two.png", "bare.png"].map(|name| folder.join(name));
        [&one, &two, &bare].into_iter().for_each(|file| made_up_logo(file, (240, 160)));
        let back = image::RgbaImage::from_pixel(480, 320, image::Rgba([20, 30, 210, 255]));
        let google = pretend(vec![(200, answer_with(&back)), (200, answer_with(&back))], Duration::from_millis(20));
        let ctx = egui::Context::default();
        let setup = Setup { server: google.server.clone(), key: Some("made-up-key-for-tests-0000000000".into()) };
        // What older versions kept for every file is left alone.
        std::fs::write(folder.join("ai.txt"), "task=own\nown=Paint it green\nextra=Paint it green").unwrap();
        let mut mode = AiMode::with(&ctx, setup, true, folder.join("ai.txt"));
        mode.prefs = Prefs { ask_each: false, rate: 10.0, rate_day: today(), task: mode.prefs.task, ..Prefs::default() };
        mode.add(vec![one.clone(), two.clone(), bare.clone()]);
        let until = |mode: &mut AiMode, done: &dyn Fn(&AiMode) -> bool| {
            for _ in 0..1000 {
                mode.work();
                if done(mode) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("it never finished");
        };
        until(&mut mode, &|mode| mode.items.iter().all(|item| item.state == State::Ready));
        assert_eq!(mode.words_of(&one), Words::default());
        assert!(mode.to_send().is_empty(), "nothing was written for them");
        mode.find(&one).unwrap().words.own = "Make the outline black".into();
        mode.find(&two).unwrap().words = Words { own: "Take the star away".into(), reads: "LUCKY".into(), ..Words::default() };
        assert_eq!(mode.to_send(), vec![one.clone(), two.clone()]);
        mode.send(mode.to_send());
        until(&mut mode, &|mode| mode.items.len() == 5);
        let asked = google.asked.lock().unwrap();
        let holds = |at: usize, words: &str| asked[at].1.contains(words);
        assert!(holds(0, "outline black") && !holds(0, "star away") && !holds(0, "LUCKY"));
        assert!(holds(1, "star away") && holds(1, "LUCKY") && !holds(1, "outline black"));
        drop(asked);
        // What was made of a file goes on with its words, and the others don't get them.
        let made = mode.items.iter().find(|item| item.of.as_ref() == Some(&one)).unwrap();
        assert_eq!(made.words.own, "Make the outline black");
        assert_eq!(mode.prefs.recent[1], ["Take the star away", "Make the outline black"]);
        assert_eq!(Prefs::load(&folder.join("ai.txt")).recent, mode.prefs.recent);
        assert_eq!(mode.words_of(&bare), Words::default());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_sideways_photo_is_turned_into_a_new_file_in_its_place() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-ai-turn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("photo.png");
        // A red corner at the top left.
        let picture = image::RgbaImage::from_fn(300, 200, |x, y| image::Rgba(if x < 30 && y < 30 { [220, 20, 30, 255] } else { [240; 4] }));
        picture.save(&file).unwrap();
        let ctx = egui::Context::default();
        let mut mode = AiMode::with(&ctx, Setup::default(), true, folder.join("ai.txt"));
        // Not asked for the rate, which would go out to the bank.
        mode.prefs = Prefs { rate: 10.0, rate_day: today(), ..Prefs::default() };
        mode.add(vec![file.clone()]);
        let until = |mode: &mut AiMode, done: &dyn Fn(&AiMode) -> bool| {
            for _ in 0..1000 {
                mode.work();
                if done(mode) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("it never finished");
        };
        until(&mut mode, &|mode| mode.items[0].state == State::Ready);
        mode.turn(file.clone(), Turn::Right);
        let turned = folder.join("photo (turned).png");
        until(&mut mode, &|mode| mode.items[0].path == turned && mode.items[0].state == State::Ready);
        assert_eq!(mode.items.len(), 1, "it takes the place of the original");
        assert_eq!(mode.selected(), Some(&*turned));
        assert_eq!(mode.items[0].size, Some((200, 300)));
        // Turned right, the top left corner is now at the top right.
        let new = image::open(&turned).unwrap().into_rgba8();
        assert_eq!(new.get_pixel(190, 10).0, [220, 20, 30, 255]);
        // The original is as it was, and the next turn is done in the same file.
        assert_eq!(image::open(&file).unwrap().into_rgba8(), picture);
        mode.turn(turned.clone(), Turn::Flip);
        until(&mut mode, &|mode| mode.turning.is_empty() && mode.items[0].state == State::Ready);
        assert_eq!(mode.items[0].path, turned);
        let new = image::open(&turned).unwrap().into_rgba8();
        assert_eq!(new.get_pixel(10, 10).0, [220, 20, 30, 255]);
        assert!(!folder.join("photo (turned) (turned).png").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_sent_image_comes_back_as_a_new_file_under_it() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-ai-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("badge.png");
        made_up_logo(&file, (240, 160));
        let back = image::RgbaImage::from_pixel(480, 320, image::Rgba([210, 30, 40, 255]));
        let google = pretend(vec![(200, answer_with(&back))], Duration::from_millis(50));
        let ctx = egui::Context::default();
        let setup = Setup { server: google.server.clone(), key: Some("made-up-key-for-tests-0000000000".into()) };
        let mut mode = AiMode::with(&ctx, setup, true, folder.join("ai.txt"));
        mode.prefs = Prefs { ask_each: false, rate: 10.0, rate_day: today(), ..Prefs::default() };
        mode.add(vec![file.clone()]);
        let until = |mode: &mut AiMode, done: &dyn Fn(&AiMode) -> bool| {
            for _ in 0..1000 {
                mode.work();
                if done(mode) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("it never finished");
        };
        until(&mut mode, &|mode| mode.items[0].state == State::Ready);
        mode.send(vec![file.clone()]);
        assert_eq!(mode.items[0].state, State::Queued);
        until(&mut mode, &|mode| mode.items.len() == 2);
        let new = &mode.items[1];
        assert_eq!(new.of.as_ref(), Some(&file));
        assert_eq!(new.path, folder.join("badge (AI no background).png"));
        assert!((new.cost.unwrap() - 0.613).abs() < 0.01);
        assert_eq!(mode.items[0].state, State::Done);
        // The new one is shown, next to its original.
        assert_eq!(mode.selected.as_ref(), Some(&new.path));
        assert_eq!(mode.pair_of(&new.path).as_ref(), Some(&file));
        // Nothing is left to send for that task, but it can be sent again, and for another task.
        assert!(mode.to_send().is_empty());
        assert!(mode.items[0].can_send());
        mode.prefs.task = Task::Upscale;
        assert_eq!(mode.to_send(), vec![file.clone()]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
