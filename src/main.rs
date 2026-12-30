#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai_http;
mod ai_key;
mod ai_mode;
mod ai_worker;
mod auto;
mod bad_bar;
mod bleed;
mod card;
mod clean;
mod colours;
mod edit;
mod eps;
mod editor;
mod even;
mod follow;
mod colour_panel;
mod changelog;
mod func;
mod mail;
mod mail_pick;
mod mail_background;
mod mail_sum;
mod update;
mod merge;
mod heic;
mod font;
mod gemini;
mod icon;
mod image;
mod image_file;
mod incoming;
mod inset;
mod judge;
mod keep;
mod large;
mod large_pick;
mod lasso;
mod logos;
mod look;
mod marks;
mod outline;
mod near;
mod page;
mod pages;
mod parts;
mod part_ai;
mod paste;
mod picker;
mod picture;
mod pdf;
mod pieces;
mod preview;
mod read;
mod reference;
mod settings;
mod shade;
mod sheet;
mod single;
mod single_bar;
mod single_mode;
mod single_worker;
mod space;
mod theme;
mod thumb;
mod trace;
mod transfer;
#[cfg(test)]
mod vector_bench;
mod twins;
mod resize;
mod ring;
mod type1;
mod vector;
mod vector_mode;
mod vector_worker;
mod worker;
mod write;
mod zip;

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender},
    },
};

use eframe::egui::{
    self, Align, Button, CursorIcon, Frame, Layout, Margin, Pos2, Rect, RichText, Slider, Stroke, Ui, UiBuilder, vec2,
};

use card::{Card, plain_colour};
use bleed::Fix;
use image_file::{is_image, is_pdf};
use incoming::News;
use logos::Logos;
use look::{bold, choice, choices, look, number, set_style, slide, tab, tick};
use outline::{MOST_CHOKE, Solid};
use editor::{Editor, Kind};
use page::Page;
use pages::{Pages, Ready};
use parts::{
    Canvas, Checkers, Footer, Clearing, ListOptions, Picked, Progress, Row, Status, View, WHOLE_SHEET, Wishes, add_buttons,
    choose_files, hint, list, list_header, put_last,
    PASTE_HINT, count_saved, message, primary, show_drop, show_in_folder, status_line, view_buttons,
};
use paste::{Pasted, paste};
use picker::{FIELD, colour_button_with};
use picture::Picture;
use settings::{AutoFix, Behind, Hold, SMALLEST_WINDOW, Settings};
use thumb::Thumb;
use single_mode::SingleMode;
use vector_mode::VectorMode;
use ai_mode::AiMode;
use worker::{Artwork, Command, Event, ForLogo, Mask, Original, ToSave};
use lasso::{InPixels, Lasso, key_of};

/// Hands out memory faster than Windows itself does.
#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Bleed of single logos that was made for the sheet, newest last: the file, how much
/// bleed, the fix, and the pixels. Switching back and forth then takes no time.
type Patches = Vec<(PathBuf, f32, Fix, bleed::Patch)>;
/// How many pixels those may have together.
const KEEP_PATCHES: usize = 12_000_000;

const DEFAULT_BLEED: f32 = 0.6;
/// How much the bleed of a logo is evened out at first.
const DEFAULT_EVEN: f32 = 0.5;
/// How many pixels at the edge of a logo are cleaned at first, and at most.
const DEFAULT_CLEAN: usize = 2;
const MOST_CLEAN: usize = 5;
/// How many pixels further in than the edge the bleed starts at first, and at most.
const DEFAULT_SKIP: usize = 2;
const MOST_SKIP: usize = 10;
/// How far one notch of the mouse wheel moves the slider for the bleed.
const EVEN_NOTCH: f32 = 0.05;
/// Width of the part on the left.
const SIDE: f32 = 252.0;
const WIDEST_SIDE: f32 = 560.0;
/// The height of the bar at the top, and the width of the one with the tools.
const HEADER: f32 = 48.0;
const TOOLS: f32 = 46.0;

fn main() -> eframe::Result {
    let window = Settings::load().window;
    let mut viewport = egui::ViewportBuilder::default();
    if let Some(place) = window.place {
        viewport = viewport.with_position(place);
    }
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_inner_size(window.size)
            .with_maximized(window.maximised)
            .with_min_inner_size(SMALLEST_WINDOW)
            // None from eframe. See `icon`.
            .with_icon(egui::IconData::default())
            // Its own can't take files from a mail. See `incoming`.
            .with_drag_and_drop(false),
        ..Default::default()
    };
    // Files can also be dropped on the program's icon.
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).flat_map(incoming::in_folder).collect();
    eframe::run_native(
        concat!("Bleed Maker ", env!("CARGO_PKG_VERSION")),
        options,
        Box::new(|cc| {
            icon::show_on(cc);
            // Whether this is a new version, before it is noted.
            let kept = Settings::were_kept();
            let mut app = App::new(&cc.egui_ctx);
            app.note_version(kept);
            app.incoming = Some(incoming::listen(cc, &cc.egui_ctx));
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
    /// What was found automatically, to be able to undo it.
    found: Vec<Found>,
    /// The logos that Fix all has had its go at, which it leaves alone from then on.
    fixed_by_all: Vec<usize>,
    /// The colours most of the edges have, for the logos where that was asked.
    outlines: Vec<(usize, [u8; 3])>,
    /// The logos that are shown as they were before they were fixed.
    looking_back: Vec<usize>,
    /// Parts that get an outline of one colour, in pixels of the sheet.
    lassos: Vec<Lasso>,
    after: Option<After>,
    mask: Option<Mask>,
    /// Left, top, right and bottom of everything on the sheet with bleed.
    area: Option<[usize; 4]>,
    /// The logos with bad bleed, once that has been looked into. They stay when
    /// the file is closed to make room.
    cards: Option<Vec<Card>>,
    /// For the list. It stays too.
    thumb: Option<Thumb>,
    progress: Option<Progress>,
    /// Whether it is all worked out, or was before it was closed to make room. Only then
    /// its logos are in the bar.
    loaded: bool,
    /// Files that were added together have the same number. Later ones have a higher one.
    batch: u64,
    /// When it was last looked at.
    used: u64,
    /// Where each logo is on the sheet with bleed, for the groups they are saved in: for
    /// which picture, and the places once they are found. The picture is held weakly, so
    /// that a new one can't take its place in memory and be taken for it.
    pieces: Option<(std::sync::Weak<preview::Preview>, Arc<std::sync::Mutex<Option<Vec<[usize; 4]>>>>)>,
}

/// The settings that were found for a logo, and what it had before.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Found {
    fix: Fix,
    before: Fix,
}

type Stamp = (u64, SystemTime);

/// A logo that was cut out to be cleaned up with AI: the file, which part, and what to send.
type CutOut = (PathBuf, Option<usize>, Result<(part_ai::Job, gemini::Size), String>);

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
            self.forget();
        }
    }

    fn forget(&mut self) {
        self.close();
        self.fixes.clear();
        self.found.clear();
        self.fixed_by_all.clear();
        self.outlines.clear();
        self.looking_back.clear();
        self.lassos.clear();
        (self.cards, self.thumb, self.area, self.loaded) = (None, None, None, false);
    }

    fn close(&mut self) {
        (self.before, self.logos, self.after, self.mask) = (None, None, None, None);
    }

    fn needs_work(&self, bleed: f32) -> bool {
        let ready = self.has_bleed(bleed) && self.after.as_ref().is_some_and(|after| after.fixes == self.shown_fixes());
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
        let shown = self.shown_fixes();
        let logos = shown.iter().chain(&after.fixes).map(|fix| fix.logo);
        logos.map(|logo| fix_for(&shown, logo)).find(|fix| *fix != fix_for(&after.fixes, fix.logo))
    }

    /// Where to get a logo from, if it is open or packed away.
    fn artwork_of(&self, logo: usize) -> Option<Artwork> {
        let suspect = || self.cards.iter().flatten().find_map(|card| card.suspect_of(logo));
        self.original().map(Artwork::Open).or_else(|| suspect().map(Artwork::Packed))
    }

    fn outline_of(&self, logo: usize) -> Option<[u8; 3]> {
        self.outlines.iter().find(|(of, _)| *of == logo).map(|(_, colour)| *colour)
    }

    /// What a logo goes back to when its automatic fix is undone.
    fn fix_before(&self, logo: usize) -> Fix {
        self.found.iter().find(|found| found.fix.logo == logo).map_or(Fix::nothing(logo), |found| found.before)
    }

    /// Whether anything was done to a logo, so that it has a before.
    fn is_fixed(&self, logo: usize) -> bool {
        fix_for(&self.fixes, logo) != Fix::nothing(logo)
    }

    fn is_found(&self, logo: usize) -> bool {
        // Whatever lassos it has.
        let plain = |fix: Fix| Fix { lasso: 0, ..fix };
        let fix = plain(fix_for(&self.fixes, logo));
        self.found.iter().any(|found| plain(found.fix) == fix && plain(found.before) != fix)
    }

    /// What tells apart the lassos on a logo.
    fn lasso_key(&self, logo: usize) -> u64 {
        key_of(&self.lassos.iter().filter(|lasso| lasso.logos.contains(&logo)).cloned().collect::<Vec<_>>())
    }

    /// The lassos on a logo, if it is shown with them.
    fn lassos_on(&self, fix: Fix) -> Vec<InPixels> {
        let on = self.lassos.iter().filter(|lasso| fix.lasso != 0 && lasso.logos.contains(&fix.logo));
        lasso::as_pixels(&on.cloned().collect::<Vec<_>>())
    }

    /// The lassos to show on the whole sheet: not those on a logo that is looked back at.
    fn shown_lassos(&self) -> Vec<InPixels> {
        let on = self.lassos.iter().filter(|lasso| !lasso.logos.iter().any(|logo| self.looking_back.contains(logo)));
        lasso::as_pixels(&on.cloned().collect::<Vec<_>>())
    }

    /// After lassos changed: the logos they were or are on are made again.
    fn lassos_changed(&mut self, logos: impl IntoIterator<Item = usize>) {
        for logo in logos {
            self.change(fix_for(&self.fixes, logo));
        }
    }

    /// The logos that a lasso drawn here is on: those whose bleed reaches it.
    fn logos_under(logos: &Logos, points: &[[f32; 2]], bleed: f32) -> Vec<usize> {
        let [l, t, r, b] = Lasso::around(points);
        let room = worker::pixels(bleed) + 8.0;
        let near = |logo: &usize| {
            let [left, top, right, bottom] = logos.area(*logo).map(|v| v as f32);
            left - room < r && l < right + room && top - room < b && t < bottom + room
        };
        (0..logos.count()).filter(near).collect()
    }

    /// The fix of a logo to show. Looking back shows it without any.
    fn shown_fix(&self, logo: usize) -> Fix {
        if self.looking_back.contains(&logo) { Fix::nothing(logo) } else { fix_for(&self.fixes, logo) }
    }

    fn shown_fixes(&self) -> Vec<Fix> {
        let mut fixes = self.fixes.clone();
        self.looking_back.iter().for_each(|&logo| set_fix(&mut fixes, Fix::nothing(logo)));
        fixes
    }

    /// Shows these logos as they were before, or as they are now.
    fn look_back(&mut self, logos: &[usize], back: bool) {
        self.looking_back.retain(|logo| !logos.contains(logo));
        if back {
            let fixed: Vec<usize> = logos.iter().copied().filter(|&logo| self.is_fixed(logo)).collect();
            self.looking_back.extend(fixed);
        }
    }

    /// Does this to a logo from now on, and shows that.
    fn change(&mut self, fix: Fix) {
        self.look_back(&[fix.logo], false);
        let lasso = self.lasso_key(fix.logo);
        set_fix(&mut self.fixes, Fix { lasso, ..fix });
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

/// How far each tool went when it was last switched off, by logo.
static SWITCHED_OFF: std::sync::Mutex<std::collections::BTreeMap<usize, [Option<f32>; 3]>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// What can be done for one logo.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tool {
    Clean,
    Skip,
    Smooth,
}

impl Tool {
    const ALL: [Self; 3] = [Self::Clean, Self::Skip, Self::Smooth];

    fn name(self) -> &'static str {
        match self {
            Self::Clean => "Clean edge",
            Self::Skip => "Skip edge",
            Self::Smooth => "Smooth bleed",
        }
    }

    fn key(self, settings: &Settings) -> Hold {
        match self {
            Self::Clean => settings.clean,
            Self::Skip => settings.skip,
            Self::Smooth => settings.smooth,
        }
    }

    fn is_on(self, fix: &Fix) -> bool {
        match self {
            Self::Clean => fix.clean > 0,
            Self::Skip => fix.skip > 0,
            Self::Smooth => fix.even.is_some(),
        }
    }

    /// Switched on again, it comes back as it was when it was switched off.
    fn switch(self, fix: &mut Fix, on: bool) {
        let mut kept = SWITCHED_OFF.lock().unwrap_or_else(|broken| broken.into_inner());
        let kept = &mut kept.entry(fix.logo).or_default()[self as usize];
        if !on && self.is_on(fix) {
            *kept = Some(self.amount(fix));
        }
        let back = |usual: f32| if on { Some(kept.unwrap_or(usual)) } else { None };
        match self {
            Self::Clean => fix.clean = back(DEFAULT_CLEAN as f32).map_or(0, |v| v as usize),
            Self::Skip => fix.skip = back(DEFAULT_SKIP as f32).map_or(0, |v| v as usize),
            Self::Smooth => fix.even = back(DEFAULT_EVEN),
        }
    }

    /// How much it does.
    fn amount(self, fix: &Fix) -> f32 {
        match self {
            Self::Clean => fix.clean as f32,
            Self::Skip => fix.skip as f32,
            Self::Smooth => fix.even.unwrap_or(DEFAULT_EVEN),
        }
    }

    /// What it was set to when it was last switched off for this logo.
    fn switched_off(self, fix: &Fix) -> Option<f32> {
        SWITCHED_OFF.lock().unwrap_or_else(|broken| broken.into_inner()).get(&fix.logo).and_then(|kept| kept[self as usize])
    }

    /// Moves its slider. What is too little for a step stays in `notches`.
    fn turn(self, fix: &mut Fix, notches: &mut f32) {
        let mut step = |depth: usize, most: usize| {
            let steps = notches.trunc();
            *notches -= steps;
            (depth as f32 + steps).clamp(1.0, most as f32) as usize
        };
        match self {
            Self::Clean => fix.clean = step(fix.clean, MOST_CLEAN),
            Self::Skip => fix.skip = step(fix.skip, MOST_SKIP),
            Self::Smooth => {
                fix.even = fix.even.map(|even| (even + *notches * EVEN_NOTCH).clamp(0.0, 1.0));
                *notches = 0.0;
            }
        }
    }
}

struct App {
    commands: Sender<Command>,
    /// For the pictures of logos in the bar with bad bleed, and whether one is being made.
    cuts: Sender<ForLogo>,
    cutting: bool,
    /// For finding the settings of logos, and the logo that this is being done for.
    finds: Sender<ForLogo>,
    finding: Option<(PathBuf, usize)>,
    /// The logos that are waiting to be fixed automatically: their file, and what each
    /// has now. The settings are found for the first one.
    fixing: Option<(PathBuf, Vec<Fix>)>,
    patches: Patches,
    /// How often files were added.
    batch: u64,
    /// The list of files was made wider or narrower, and that isn't kept yet.
    files_moved: bool,
    /// What the fixes of each file were, for Ctrl+Z: the latest last.
    history: Vec<(u64, Step)>,
    /// The settings and bleed as they were at the last look, to notice a change.
    known_settings: Option<(Box<Settings>, f32)>,
    /// The fixes as they were at the last look, to notice a change.
    known_fixes: std::collections::BTreeMap<PathBuf, (Vec<Fix>, Vec<Lasso>)>,
    events: Receiver<Event>,
    items: Vec<Item>,
    selected: Option<PathBuf>,
    /// The selected ones in the list, also those that aren't in the preview.
    marked: Vec<PathBuf>,
    /// Looks into PDFs before they are added.
    pages: Pages,
    /// Mails that were dropped, whose parts are being chosen.
    mails: mail_pick::MailPick,
    /// A newer version on GitHub, once that is known.
    updates: update::Updates,
    /// The tool bar, and what its tools do.
    editor: Editor,
    /// The logo that was clicked in the selected file.
    logo: Option<usize>,
    /// What the mouse wheel changes for that logo, after its key was pressed.
    wheel: Option<Tool>,
    /// The same for a logo in the bar with bad bleed: the file and the logo.
    card: Option<(PathBuf, usize, Tool)>,
    /// Whether the pointer is on that bar, and how far its list is scrolled.
    on_bar: bool,
    bar_offset: f32,
    /// Where to scroll that list to.
    move_to: Option<f32>,
    /// A logo of that list that has to stay where it is when others are added above it:
    /// the file, the logo, and its top in the window.
    anchor: Option<(PathBuf, usize, f32)>,
    /// The logo in that bar that the mouse wheel zooms: the file and the logo. Not
    /// until the pointer moves, if scrolling the list brought it there.
    focus: Option<(PathBuf, usize)>,
    focus_ready: bool,
    /// Whether the pointer is on one of its logos, where the keys work.
    over_card: bool,
    /// Whether the wheel last turned in notches, and not smoothly like a touchpad.
    notched: bool,
    /// Whether it also shows logos that may well be fine.
    less_clear: bool,
    /// Width and height of the sheet's part of the window, in screen pixels.
    space: egui::Vec2,
    /// The part of a notch that the wheel was turned.
    notches: f32,
    bleed: f32,
    /// The bleed to show. Follows `bleed` once it isn't being dragged.
    wanted: f32,
    /// The group of logos that was clicked last, by a place in it, and its file.
    group_pick: Option<(PathBuf, [usize; 2])>,
    /// The box drawn with Shift to join groups, from where it started to the pointer.
    boxing: Option<[Pos2; 2]>,
    /// Pictures shown beside the work, such as how the print should look.
    references: reference::References,
    /// Logos of Single logo that are being cleaned up with AI.
    part_jobs: Vec<part_ai::Job>,
    /// Those that aren't sent yet: the file, and which part. And where they come in once
    /// they are cut out.
    part_cutting: Vec<(PathBuf, Option<usize>)>,
    cut_out: (Sender<CutOut>, Receiver<CutOut>),
    /// One that waits for a yes before it is sent, and at what size.
    part_asking: Option<(part_ai::Job, gemini::Size)>,
    /// Cleaned-up logos that were put back: the file, which part, and the new file.
    put_back: (Sender<(PathBuf, Option<usize>, Result<PathBuf, String>)>, Receiver<(PathBuf, Option<usize>, Result<PathBuf, String>)>),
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
    /// The logos that are shown as they were before, and what is held down for that.
    looking_back: Option<(PathBuf, Vec<usize>, Held)>,
    /// Something to say for a moment.
    message: Option<(String, Instant)>,
    /// Tells about files that are dragged over the window.
    incoming: Option<Receiver<News>>,
    /// Those that are over it now.
    held: Option<Vec<PathBuf>>,
    colours: colour_panel::ColourPanel,
    /// The list of what is new, if it is open, with how many versions of it are new.
    changelog: Option<usize>,
    /// Files that are being merged, the mode the new one goes to, how,
    /// and the file it replaces when it is merged again.
    merging: Option<(Mode, std::thread::JoinHandle<Result<PathBuf, String>>, Merged, Option<PathBuf>)>,
    /// The files that were merged here, with what they were made from.
    merged: std::collections::HashMap<PathBuf, Merged>,
    /// Where what is held is, in the window.
    held_at: Option<Pos2>,
    /// The way of working what is held is over, and what it was over when it was let go.
    drop_over: Option<Mode>,
    /// Files without alignment marks that were put in the list with marks by hand, so they stay.
    by_hand: Vec<PathBuf>,
    /// The side of Add bleed that was shown last.
    bleed_side: Mode,
    /// Touch-up shows the vector of the file on the screen, once it has one, instead of
    /// the picture.
    touch_vector: bool,
    dropped_in: Option<Mode>,
    /// How many times something was let go that is still on its way.
    fetching: usize,
    /// The logos that get a colour for their outline from where is clicked next, and
    /// their file.
    picking: Option<(PathBuf, Vec<usize>)>,
    /// Whether lassos are drawn on the sheet.
    lassoing: bool,
    /// The logo in the bar that lassos are drawn on: its file and card.
    card_lasso: Option<(PathBuf, usize)>,
    /// The corners of a lasso while it is drawn.
    drawing: Option<Vec<[f32; 2]>>,
    /// The lasso on the sheet, and the one in the bar, whose colour is picked from the
    /// picture.
    lasso_pick: Option<usize>,
    card_pick: Option<usize>,
    /// The list of the other bar, while this one is used.
    put_aside: single_bar::BarList,
    single_bar: single_bar::SingleBar,
    /// Whether the list is that of Single logo now.
    is_single_bar: bool,
    /// One of the last files that were saved and closed.
    closed: Option<PathBuf>,
    /// Downloads in the browser that are waited for.
    downloading: Vec<Downloading>,
    vectors: VectorMode,
    single: SingleMode,
    ai: AiMode,
}

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Bleed,
    Original,
    Mask,
}

/// A change that Ctrl+Z can take back, with what was there before it.
enum Step {
    Fixes(PathBuf, Vec<Fix>, Vec<Lasso>),
    /// The settings, and the bleed.
    Settings(Box<Settings>, f32),
    /// Files that were taken off the list, with where they were.
    Removed(Vec<(usize, Item)>),
    /// What was changed in a file with its buttons.
    Edits(PathBuf, edit::Edits),
    /// Which logos of a file are saved in one group.
    Joins(PathBuf, Vec<Vec<[usize; 2]>>),
}

/// Those settings that are chosen while working: these, with what is about the window
/// and what was seen taken from `now`.
fn undoable(settings: &Settings, now: &Settings) -> Settings {
    Settings {
        window: now.window,
        files_width: now.files_width,
        seen_version: now.seen_version.clone(),
        bad: settings::BadBar { width: now.bad.width, ..settings.bad },
        ..settings.clone()
    }
}

/// The parts of the program.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Bleed,
    Single,
    Vector,
    /// Sends pictures to Google's image AI.
    Ai,
}

impl Mode {
    const ALL: [(Self, &str); 4] =
        [(Self::Bleed, "Add bleed"), (Self::Single, "Single logo"), (Self::Vector, "Touch-up as vector"), (Self::Ai, "Touch-up")];
    /// Add bleed has files with alignment marks on one side and single logos on the other.
    /// Touch-up has AI clean-up, vectors and outlines for the same list of files.
    const TABS: [(Self, &str); 2] = [(Self::Bleed, "Add bleed"), (Self::Ai, "Touch-up")];

    /// The tab it is shown in.
    fn tab(self) -> Self {
        match self {
            Self::Single => Self::Bleed,
            Self::Vector => Self::Ai,
            mode => mode,
        }
    }
}

/// Shown while large files are looked through.
const READING: &str = "Reading the files…";

/// A download in the browser that is waited for, until this is dropped.
struct Downloading {
    come: Receiver<Vec<PathBuf>>,
    wanted: Arc<AtomicBool>,
}

impl Drop for Downloading {
    fn drop(&mut self) {
        self.wanted.store(false, Ordering::Relaxed);
    }
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        set_style(ctx);
        let settings = Settings::load();
        let smallest = settings.vector_smallest;
        read::set_pms_100_white(settings.saving.pms_100_white);
        settings::set_made_endings(&settings.saving);
        theme::wear(ctx, settings.theme, &settings.own_themes);
        let wake = ctx.clone();
        let (commands, [cuts, finds], events) = worker::start(move || wake.request_repaint());
        Self {
            commands,
            cuts,
            cutting: false,
            finds,
            finding: None,
            fixing: None,
            patches: Vec::new(),
            batch: 0,
            files_moved: false,
            history: Vec::new(),
            known_settings: None,
            known_fixes: std::collections::BTreeMap::new(),
            events,
            items: Vec::new(),
            selected: None,
            marked: Vec::new(),
            pages: Pages::new(ctx),
            mails: mail_pick::MailPick::new(ctx),
            updates: {
                let mut updates = update::Updates::new(ctx);
                if settings.look_for_updates && !cfg!(test) {
                    updates.look();
                }
                updates
            },
            editor: {
                let mut editor = Editor::new(ctx);
                editor.inside_too = settings.background_inside;
                editor
            },
            logo: None,
            wheel: None,
            card: None,
            on_bar: false,
            bar_offset: 0.0,
            move_to: None,
            anchor: None,
            focus: None,
            focus_ready: false,
            over_card: false,
            notched: true,
            less_clear: false,
            space: vec2(800.0, 600.0),
            notches: 0.0,
            bleed: settings.bleed_width,
            wanted: settings.bleed_width,
            group_pick: None,
            boxing: None,
            references: reference::References::new(),
            part_jobs: Vec::new(),
            part_cutting: Vec::new(),
            cut_out: std::sync::mpsc::channel(),
            part_asking: None,
            put_back: std::sync::mpsc::channel(),
            opening: None,
            room: files_that_fit(),
            shown: Shown::Bleed,
            settings,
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
            looking_back: None,
            message: None,
            incoming: None,
            held: None,
            colours: colour_panel::ColourPanel::default(),
            changelog: None,
            merging: None,
            merged: Default::default(),
            held_at: None,
            drop_over: None,
            by_hand: Vec::new(),
            bleed_side: Mode::Bleed,
            touch_vector: false,
            dropped_in: None,
            fetching: 0,
            picking: None,
            lassoing: false,
            card_lasso: None,
            drawing: None,
            lasso_pick: None,
            card_pick: None,
            put_aside: single_bar::BarList::of_single(),
            single_bar: single_bar::SingleBar::default(),
            is_single_bar: false,
            closed: None,
            downloading: Vec::new(),
            vectors: VectorMode::new(ctx, DEFAULT_BLEED, smallest, files_that_fit() * 3),
            single: SingleMode::new(ctx),
            ai: AiMode::new(ctx),
        }
    }

    /// Adds files from outside to the list on screen. One that was removed from every list
    /// starts afresh, unless the settings say to remember it.
    fn drop_files(&mut self, files: Vec<PathBuf>) {
        if !self.settings.remember_removed {
            for file in &files {
                if !self.is_listed(file) {
                    edit::forget(file);
                    worker::set_joins(file, Vec::new());
                }
            }
        }
        self.bring_in(files, false);
    }

    /// Whether a file is in the list of any mode.
    fn is_listed(&self, file: &Path) -> bool {
        self.items.iter().any(|item| item.path == file) || self.single.has(file) || self.vectors.has(file) || self.ai.has(file)
    }

    /// Adds files to the list on screen, once it is known how many pages they have.
    fn bring_in(&mut self, files: Vec<PathBuf>, from_mail: bool) {
        // What is in zip files comes in as if it was dropped.
        let (zips, files): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|file| zip::is_zip(file));
        if !zips.is_empty() {
            // The download that was waited for can be one of them.
            self.downloading.clear();
            self.pasted.extend(zips.iter().filter(|file| paste::is_pasted(file)).cloned());
            self.pages.unzip(zips, from_mail);
        }
        // Mails ask what in them to bring in.
        let (mails, files): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|file| mail::is_mail(file));
        for mail in mails {
            self.mails.look_into(mail);
        }
        if files.is_empty() {
            return;
        }
        self.pasted.extend(files.iter().filter(|file| paste::is_pasted(file)).cloned());
        // Files go to the list with alignment marks, and move on once it is known they have none.
        let mode = self.mode.tab();
        match files.iter().any(|file| is_pdf(file)) {
            true => self.pages.look_into(files, pages::To { mode, sizes: Vec::new(), from_mail }),
            false => self.add_to(mode, files),
        }
    }

    fn add_to(&mut self, mode: Mode, files: Vec<PathBuf>) {
        match mode {
            Mode::Bleed => {
                self.add(files);
                // To see the new ones.
                if self.mode == Mode::Single {
                    self.go_to(Mode::Bleed);
                }
            }
            Mode::Single => self.single.add(files),
            // Touch-up has one list, and these are made into vectors right away.
            Mode::Vector => {
                self.ai.add(files.clone());
                if let Some(first) = files.first() {
                    self.ai.select(first.clone());
                }
                self.vectors.add(files);
                self.touch_vector = true;
            }
            Mode::Ai => self.ai.add(files),
        }
    }

    /// Whether Touch-up shows the vector of the file on the screen.
    fn shows_vector(&self) -> bool {
        self.mode == Mode::Ai && self.touch_vector && self.ai.selected().is_some_and(|file| self.vectors.has(file))
    }

    /// Touch-up's vectors follow its list: only of files in it, and of the one on the screen.
    fn follow_touch_up(&mut self) {
        let ai = &self.ai;
        self.vectors.keep_only(|file| ai.has(file));
        if let Some(file) = self.ai.selected().filter(|file| self.vectors.has(file))
            && self.vectors.selected() != Some(file)
        {
            self.vectors.select(file.to_owned());
        }
    }

    /// The vector side of Touch-up: a button to make one of the file on the screen, then
    /// what it looks like and how it is saved.
    fn vector_panel(&mut self, ui: &mut Ui) {
        let text = |ui: &mut Ui, text: &str| {
            ui.add(egui::Label::new(RichText::new(text).weak()).wrap());
        };
        let Some(file) = self.ai.selected().map(Path::to_owned) else {
            ui.label(bold("Outline and vector", 13.5));
            ui.add_space(6.0);
            text(ui, "Choose an image in the list.");
            return;
        };
        ui.add_enabled_ui(!self.single.saving, |ui| crate::ring::controls(ui, &file));
        ui.add_space(6.0);
        look::divider(ui);
        ui.add_space(6.0);
        ui.label(bold("Vector", 13.5));
        ui.add_space(6.0);
        if !self.vectors.has(&file) {
            text(ui, "Traces the image on the screen into shapes, sharp at any size. Its colours and details can be chosen after.");
            ui.add_space(10.0);
            let usable = self.ai.usable() == Some(file.as_path());
            let button = ui.add_enabled(usable, parts::primary(ui, "Make vector").min_size(vec2(ui.available_width(), 38.0)));
            if button.clicked() {
                self.vectors.add(vec![file.clone()]);
                self.vectors.select(file);
                self.touch_vector = true;
            }
            return;
        }
        ui.horizontal(|ui| {
            let about = "Shows the image as it is, to clean it up with AI";
            if choice(ui, "Picture", !self.touch_vector).on_hover_text(about).clicked() {
                self.touch_vector = false;
            }
            if choice(ui, "Vector", self.touch_vector).on_hover_text("Shows the shapes it was traced into").clicked() {
                self.touch_vector = true;
            }
        });
        ui.add_space(8.0);
        if !self.touch_vector {
            text(ui, "Click Vector to see the shapes, and to choose their colours and how they are saved.");
            return;
        }
        if self.vectors.panel(ui, &mut self.settings) {
            self.keep_settings();
        }
        if self.vectors.smallest != self.settings.vector_smallest {
            self.settings.vector_smallest = self.vectors.smallest;
            self.keep_settings();
        }
    }

    /// Adds files to another mode and shows that one.
    fn move_to_mode(&mut self, (files, mode): (Vec<PathBuf>, Mode)) {
        if self.mode == Mode::Single && mode == Mode::Bleed {
            self.by_hand.extend(files.iter().cloned());
        }
        // Those that were only made for this are thrown away at the end.
        self.pasted.extend(files.iter().filter(|file| paste::is_pasted(file)).cloned());
        self.add_to(mode, files);
        self.go_to(mode);
    }

    /// Shows another part of the program, as it is without any tool.
    fn go_to(&mut self, mode: Mode) {
        // Vectors are made in Touch-up.
        let mode = match mode {
            Mode::Vector => {
                self.touch_vector = true;
                Mode::Ai
            }
            mode => mode,
        };
        if self.mode != mode {
            (self.mode, self.editor.kind) = (mode, Kind::Move);
        }
        if mode.tab() == Mode::Bleed {
            self.bleed_side = mode;
        }
    }

    /// Goes to a tab, and in Add bleed to the side that was shown last.
    fn go_to_tab(&mut self, mode: Mode) {
        if mode.tab() != self.mode.tab() {
            self.go_to(if mode == Mode::Bleed { self.bleed_side } else { mode });
        }
    }

    /// Files in the list with alignment marks that turn out to have none go to the other
    /// list, unless they were put there by hand. Pictures never have them.
    fn sort_out(&mut self) {
        if self.saving {
            return;
        }
        let without = |item: &Item| match is_pdf(&item.path) {
            true => edit::marks_known(&item.path) == Some(false),
            false => !matches!(item.status, Status::Unreadable(_)),
        };
        let by_hand = &self.by_hand;
        let moving: Vec<PathBuf> = self.items.iter().filter(|item| without(item) && !by_hand.contains(&item.path)).map(|item| item.path.clone()).collect();
        if moving.is_empty() {
            return;
        }
        let shown = self.selected.clone().filter(|file| self.mode == Mode::Bleed && moving.contains(file));
        self.take_off(|item| moving.contains(&item.path));
        self.single.add_quietly(moving);
        // The one on the screen stays there.
        if let Some(file) = shown {
            self.go_to(Mode::Single);
            self.single.select(file);
        }
    }

    /// Add bleed shows the side that has files, when the other has none.
    fn settle_side(&mut self) {
        match self.mode {
            Mode::Bleed if self.items.is_empty() && !self.single.is_empty() => self.go_to(Mode::Single),
            Mode::Single if self.single.is_empty() && !self.items.is_empty() => self.go_to(Mode::Bleed),
            _ => {}
        }
    }

    /// Takes away the background of a PDF that has one, or brings it back, without going to
    /// the tool for that.
    fn background_button(&mut self, ui: &Ui, space: Rect) {
        let file = self.usable().filter(|_| self.mode != Mode::Vector).map(Path::to_owned);
        let Some(file) = file else { return };
        // A single logo can only have its marks brought back, which takes it to the other list.
        let no_marks = edit::of(&file).no_marks;
        let marks = edit::has_marks(&file) && (self.mode == Mode::Bleed || self.mode == Mode::Single && no_marks);
        let background = edit::background_of(&file).is_some();
        if !background && !marks {
            return;
        }
        let away = !edit::is_without_background(&file);
        let (text, about) = match away {
            true => ("Remove background", "Takes away what is behind the artwork, also where it shows inside the logos"),
            false => ("Bring background back", "Puts back what was behind the artwork"),
        };
        let place = egui::Area::new(egui::Id::unique("background button")).pivot(egui::Align2::RIGHT_TOP);
        let place = place.fixed_pos(space.right_top() + vec2(-12.0, 12.0)).constrain_to(space);
        // Like Save, so that it is seen.
        let button = if away { parts::primary(ui, text) } else { Button::new(text) };
        let button = button.wrap_mode(egui::TextWrapMode::Extend).min_size(vec2(0.0, 34.0));
        let (clicked, marks_clicked) = place
            .show(ui.ctx(), |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
                    let clicked = background && ui.add(button).on_hover_text(about).clicked();
                    // Below it, for the marks of the sheet template.
                    let marks_clicked = marks && {
                        let (text, about) = match no_marks {
                            false => ("Remove alignment marks", "Leaves the registration marks out of what is saved"),
                            true => ("Bring alignment marks back", "Puts the registration marks back"),
                        };
                        let button = Button::new(text).wrap_mode(egui::TextWrapMode::Extend).min_size(vec2(0.0, 30.0));
                        ui.add(button).on_hover_text(about).clicked()
                    };
                    (clicked, marks_clicked)
                })
                .inner
            })
            .inner;
        if clicked || marks_clicked {
            self.history.push((parts::undo_tick(), Step::Edits(file.clone(), edit::of(&file))));
        }
        if (clicked && edit::take_background(&file, away)) || (marks_clicked && edit::take_marks(&file, !no_marks)) {
            self.reopen_everywhere(ui.ctx(), &file);
        }
        if marks_clicked {
            self.marks_moved(file, !no_marks);
        }
    }

    /// A file without its alignment marks goes to the list of those without, and back
    /// with them.
    fn marks_moved(&mut self, file: PathBuf, gone: bool) {
        match gone {
            true if self.mode == Mode::Bleed => {
                self.take_off(|item| item.path == file);
                self.by_hand.retain(|other| *other != file);
                self.single.add(vec![file]);
                self.go_to(Mode::Single);
            }
            false if self.mode == Mode::Single => {
                let _ = self.single.picked(Some(Picked::Remove(vec![file.clone()])), &self.settings);
                self.add(vec![file]);
                self.go_to(Mode::Bleed);
            }
            _ => {}
        }
    }

    /// Opens a file again in every way of working, after it was changed.
    fn reopen_everywhere(&mut self, ctx: &egui::Context, file: &Path) {
        self.reopen(ctx, file);
        self.single.reopen(ctx, file, &self.settings);
        self.vectors.reopen(ctx, file);
        self.ai.reopen(file);
    }

    /// The PDF on the screen whose colours can be changed, if any.
    fn with_colours(&self) -> Option<PathBuf> {
        let file = self.usable().filter(|_| matches!(self.mode, Mode::Bleed | Mode::Single))?;
        (is_pdf(file) && edit::colours_of(file).is_some()).then(|| file.to_owned())
    }

    /// The colours of the file beside the settings, if they are asked for.
    fn colour_panel(&mut self, ui: &mut Ui) {
        if !self.colours.open {
            return;
        }
        let Some(file) = self.with_colours() else { return };
        let panel = Frame::new().fill(look(ui).panel).inner_margin(Margin::symmetric(14, 14));
        let before = edit::of(&file);
        let changed = egui::Panel::right("colour editor").resizable(false).exact_size(250.0).frame(panel).show(ui, |ui| self.colours.show(ui, &file)).inner;
        if changed {
            self.history.push((parts::undo_tick(), Step::Edits(file.clone(), before)));
            self.reopen_everywhere(ui.ctx(), &file);
        }
    }

    /// The button in the tool bar that shows the colours of the file.
    fn colours_button(&mut self, ui: &mut Ui) {
        if self.with_colours().is_none() {
            return;
        }
        ui.add_space(3.0);
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
        ui.painter().rect_filled(line.shrink2(vec2(5.0, 0.0)), 0.0, look(ui).line);
        ui.add_space(3.0);
        let about = "The colours of the shapes in this file, to change one into another";
        // A palette: a ring with dots of colour.
        let icon = |ui: &Ui, middle: Pos2, ink: egui::Color32| {
            ui.painter().circle_stroke(middle, 8.0, Stroke::new(1.5, ink));
            for (at, colour) in [(-2.4f32, [230, 70, 60]), (-1.3, [250, 200, 40]), (-0.2, [60, 160, 230])] {
                let place = middle + vec2(at.cos(), at.sin()) * 4.5;
                ui.painter().circle_filled(place, 1.8, egui::Color32::from_rgb(colour[0], colour[1], colour[2]));
            }
        };
        if editor::bar_button(ui, self.colours.open, "Colours", about, icon).clicked() {
            self.colours.open = !self.colours.open;
        }
    }

    /// Does what one of the other modes asks for.
    fn grant(&mut self, wishes: Wishes) {
        if wishes.keep_settings {
            self.keep_settings();
        }
        if wishes.paste {
            self.paste();
        }
        if wishes.choose {
            self.choose();
        }
        if let Some(moved) = wishes.moved {
            self.move_to_mode(moved);
        }
        if wishes.background {
            self.editor.kind = Kind::Background;
        }
        if let Some(files) = wishes.merge {
            self.start_merging(files);
        }
    }

    /// Merges files into one new file, which is added to the mode on the screen.
    fn start_merging(&mut self, files: Vec<PathBuf>) {
        let how = Merged { files, way: self.settings.merge_way, gap: self.settings.merge_gap };
        self.merge_as(how, None);
    }

    /// Merges them in this way, into `into` if they were merged before.
    fn merge_as(&mut self, how: Merged, into: Option<PathBuf>) {
        if self.merging.is_some() {
            return;
        }
        let (files, way, gap, to) = (how.files.clone(), how.way, how.gap, into.clone());
        let work = std::thread::spawn(move || {
            worker::unless_it_breaks(|| match &to {
                Some(to) => merge::merge_into(&files, way, gap, to),
                None => merge::merge(&files, way, gap),
            })
        });
        self.merging = Some((self.mode, work, how, into));
    }

    /// Adds the merged file once it is there.
    fn check_merging(&mut self, ctx: &egui::Context) {
        let Some((_, work, ..)) = &self.merging else { return };
        if !work.is_finished() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        let Some((mode, work, how, into)) = self.merging.take() else { return };
        match work.join().unwrap_or_else(|_| Err("Couldn't merge these files".into())) {
            Ok(file) => {
                self.merged.insert(file.clone(), how);
                if into.is_some() {
                    // What was done to the old one doesn't fit the new one.
                    edit::set(&file, edit::Edits::default());
                    self.reopen_everywhere(ctx, &file);
                } else {
                    // A merged sheet stays where it was made, with or without marks.
                    if mode == Mode::Bleed {
                        self.by_hand.push(file.clone());
                    }
                    self.add_to(mode, vec![file]);
                }
            }
            Err(why) => self.problem = Some(why),
        }
    }

    /// Over a merged file: how far apart and in what order its parts are,
    /// which merges it again when changed.
    fn merged_bar(&mut self, ui: &Ui, space: Rect) {
        let file = self.usable().filter(|_| matches!(self.mode, Mode::Bleed | Mode::Single)).map(Path::to_owned);
        let Some(file) = file else { return };
        let Some(how) = self.merged.get_mut(&file) else { return };
        let busy = self.merging.is_some();
        let place = egui::Area::new(egui::Id::unique(("merged bar", &file))).pivot(egui::Align2::CENTER_TOP);
        let place = place.fixed_pos(space.center_top() + vec2(0.0, 12.0)).constrain_to(space);
        let (mut again, mut keep) = (false, false);
        place.show(ui.ctx(), |ui| {
            let frame = Frame::popup(ui.style()).inner_margin(Margin::symmetric(14, 10));
            frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Merged from {} files", how.files.len())).strong())
                        .on_hover_text(how.files.iter().map(|file| settings::short_name(file)).collect::<Vec<_>>().join("\n"));
                    ui.separator();
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.label("Space between");
                        let gap = egui::DragValue::new(&mut how.gap).range(0.0..=100.0).speed(0.2).max_decimals(1).suffix(" mm");
                        let gap = ui.add(gap).on_hover_text("How far apart the logos are. Drag or type");
                        // Merged again once it is let go, not on every step.
                        if gap.drag_stopped() || gap.changed() && !gap.dragged() {
                            again = true;
                        }
                        ui.separator();
                        for (way, name, about) in merge::Arrange::ALL {
                            if ui.selectable_label(how.way == way, name).on_hover_text(about).clicked() && how.way != way {
                                how.way = way;
                                again = true;
                            }
                        }
                    });
                    if busy {
                        ui.spinner();
                    }
                    keep = again;
                });
            });
        });
        if again {
            let how = how.clone();
            (self.settings.merge_gap, self.settings.merge_way) = (how.gap, how.way);
            self.merge_as(how, Some(file));
        }
        if keep {
            self.keep_settings();
        }
    }

    /// The file on the screen, if it can be used.
    fn usable(&self) -> Option<&Path> {
        match self.mode {
            Mode::Bleed => self.current().filter(|item| !matches!(item.status, Status::Unreadable(_))).map(|item| &*item.path),
            Mode::Single => self.single.usable(),
            Mode::Vector => self.vectors.usable(),
            Mode::Ai => self.ai.usable(),
        }
    }

    /// Goes on with the tools, and opens files again that were changed with those.
    fn use_tools(&mut self, ui: &Ui) {
        let file = self.usable().map(Path::to_owned);
        // Sizes from a mail for logos that are all in this one file, for the images made of it.
        self.editor.sizes = match (&file, self.mode) {
            (Some(file), Mode::Single) => self.single.mail_sizes(file),
            _ => Vec::new(),
        };
        let saving = self.all_saving().contains(&true);
        // The list and the header work with the changed file.
        let pointer = ui.input(|i| i.pointer.latest_pos());
        let done = pointer.is_some_and(|pointer| pointer.x < self.settings.files_width || pointer.y < HEADER);
        self.editor.blocked = self.pages.is_asking() || self.mails.is_asking() || self.page.is_some();
        // What the main window has open already need not be opened again.
        let ready = match self.mode {
            Mode::Bleed => self.current().and_then(|item| item.before.as_ref()).map(Picture::preview),
            _ => None,
        };
        for file in self.editor.work(file.as_deref(), self.settings.saving.keep_rgb, saving, done, ready) {
            self.reopen(ui.ctx(), &file);
            self.single.reopen(ui.ctx(), &file, &self.settings);
            self.vectors.reopen(ui.ctx(), &file);
            self.ai.reopen(&file);
        }
        if let Some(text) = self.editor.message.take() {
            self.message = Some((text, Instant::now()));
        }
        // The one they were made of stays on the screen.
        let made = std::mem::take(&mut self.editor.made);
        let sized = std::mem::take(&mut self.editor.sized);
        if !made.is_empty() {
            self.pasted.extend(made.iter().cloned());
            if let (Some(from), Mode::Single) = (&file, self.mode) {
                for (new, at) in &sized {
                    self.single.separated_in_size(from, new, *at);
                }
            }
            self.add_to(self.mode, made.clone());
            if let Some(file) = file {
                // Right below the one they come from.
                match self.mode {
                    Mode::Bleed => crate::parts::put_after(&mut self.items, &made, &file, |item| &item.path),
                    Mode::Single => self.single.put_after(&made, &file),
                    Mode::Vector => self.vectors.put_after(&made, &file),
                    Mode::Ai => self.ai.put_after(&made, &file),
                }
                match self.mode {
                    Mode::Bleed => self.select(file),
                    Mode::Single => self.single.select(file),
                    Mode::Vector => self.vectors.select(file),
                    Mode::Ai => self.ai.select(file),
                }
            }
        }
    }

    /// Opens a file again after something was taken out of it.
    fn reopen(&mut self, ctx: &egui::Context, file: &Path) {
        let Some(at) = self.items.iter().position(|item| item.path == file) else { return };
        if self.opening.is_some() || self.cutting || self.finding.is_some() {
            // It can be about how it was before.
            self.start_workers(ctx);
        }
        self.patches.retain(|(path, ..)| path != file);
        let item = &mut self.items[at];
        item.forget();
        (item.status, item.progress) = (Status::Waiting, None);
        if self.selected.as_deref() == Some(file) {
            self.logo = None;
        }
    }

    fn start_workers(&mut self, ctx: &egui::Context) {
        let wake = ctx.clone();
        (self.commands, [self.cuts, self.finds], self.events) = worker::start(move || wake.request_repaint());
        (self.opening, self.cutting, self.finding, self.fixing) = (None, false, None, None);
    }

    /// The file on screen in the tab that is open.
    fn on_screen(&self) -> Option<&Path> {
        match self.mode {
            Mode::Bleed => self.current().map(|item| item.path.as_path()),
            Mode::Single => self.single.selected(),
            Mode::Vector => self.vectors.selected(),
            Mode::Ai => self.ai.selected(),
        }
    }

    /// Sends a logo that was asked to be cleaned up with AI in Single logo, and puts what
    /// comes back where it was.
    fn clean_parts(&mut self, ui: &Ui) {
        let say = |why: String| Some((why, Instant::now()));
        if let Some((file, part)) = self.single.ai_wish.take() {
            match self.single.cut_for_ai(&file, part) {
                _ if !self.ai.has_key() => self.message = say("Add your Google API key in Touch-up first".into()),
                Ok(cut) => {
                    self.single.cleaning.push((file.clone(), part));
                    self.part_cutting.push((file.clone(), part));
                    let (news, wake) = (self.cut_out.0.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let _ = news.send((file, part, worker::unless_it_breaks(cut)));
                        wake.request_repaint();
                    });
                }
                Err(why) => self.message = say(why),
            }
        }
        // One question at a time.
        while self.part_asking.is_none()
            && let Ok((file, part, cut)) = self.cut_out.1.try_recv()
        {
            match cut {
                Ok((job, size)) if self.ai.asks_each() => self.part_asking = Some((job, size)),
                Ok((job, size)) => self.send_part(job, size),
                Err(why) => {
                    self.not_sent(&file, part);
                    self.message = say(why);
                }
            }
        }
        self.ask_to_send_part(ui);
        for (crop, result) in self.ai.take_parts() {
            let Some(at) = self.part_jobs.iter().position(|job| job.crop == crop) else { continue };
            let job = self.part_jobs.remove(at);
            match result {
                Ok(made) => {
                    let (news, wake) = (self.put_back.0.clone(), ui.ctx().clone());
                    std::thread::spawn(move || {
                        let result = worker::unless_it_breaks(|| part_ai::put_back(&job, &made));
                        let _ = news.send((job.file.clone(), job.part, result));
                        wake.request_repaint();
                    });
                }
                Err(why) => {
                    self.single.cleaning.retain(|(file, part)| (file, *part) != (&job.file, job.part));
                    self.message = say(format!("The logo wasn't cleaned up: {why}"));
                }
            }
        }
        // How far each one has come. Those no longer with Google are being put back.
        self.single.cleaning_progress = self
            .single
            .cleaning
            .iter()
            .map(|(file, part)| {
                if self.part_cutting.iter().any(|(cut, which)| (cut, which) == (file, part)) {
                    return (file.clone(), *part, "Getting it ready to send".into(), 0.02);
                }
                let job = self.part_jobs.iter().find(|job| job.file == *file && job.part == *part);
                let (text, done) = job
                    .and_then(|job| self.ai.part_progress(&job.crop))
                    .unwrap_or_else(|| ("Putting it back in the file".into(), 0.95));
                (file.clone(), *part, text, done)
            })
            .collect();
        while let Ok((file, part, result)) = self.put_back.1.try_recv() {
            self.single.cleaning.retain(|(old, was)| (old, *was) != (&file, part));
            match result {
                Ok(new) => {
                    let name = parts::file_name(&new);
                    self.single.swap_file(ui.ctx(), &file, new, &self.settings);
                    self.message = say(format!("Cleaned up with AI and put back, in a new file: {name}"));
                }
                Err(why) => self.message = say(why),
            }
        }
    }

    fn send_part(&mut self, job: part_ai::Job, size: gemini::Size) {
        match self.ai.send_part(job.crop.clone(), size) {
            Ok(()) => {
                self.part_cutting.retain(|(file, part)| (file, *part) != (&job.file, job.part));
                self.part_jobs.push(job);
            }
            Err(why) => {
                self.not_sent(&job.file, job.part);
                self.message = Some((why, Instant::now()));
            }
        }
    }

    /// For a logo that won't be sent after all.
    fn not_sent(&mut self, file: &Path, part: Option<usize>) {
        let others = |(old, which): &(PathBuf, Option<usize>)| (old.as_path(), *which) != (file, part);
        self.part_cutting.retain(others);
        self.single.cleaning.retain(others);
    }

    /// Asks before a logo is sent to be cleaned up, if every file is to be asked about.
    fn ask_to_send_part(&mut self, ui: &Ui) {
        let Some((job, size)) = &self.part_asking else { return };
        let look = look(ui);
        let frame = Frame::new().fill(look.header).stroke(Stroke::new(1.0, look.edge)).inner_margin(Margin::same(20));
        let what = match job.part {
            Some(part) => format!("Part {} of {}", part + 1, parts::file_name(&job.file)),
            None => parts::file_name(&job.file),
        };
        let cost = format!("Clean up, no background · {} · about {}", size.name(), self.ai.cost_of_part(*size));
        let mut answer = None;
        let shown = egui::Modal::new(egui::Id::unique("send a part to clean up")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width(420.0);
            ui.label(bold("Send this logo to Google?", 16.0));
            ui.add_space(6.0);
            ui.add(egui::Label::new(what).truncate());
            ui.label(RichText::new(cost).small().weak());
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(parts::primary(ui, "Send").min_size(vec2(80.0, 0.0))).clicked() {
                    answer = Some(true);
                }
                if ui.button("Don't send").clicked() {
                    answer = Some(false);
                }
            });
        });
        if shown.should_close() && answer.is_none() {
            answer = Some(false);
        }
        match answer {
            Some(true) => {
                let (job, size) = self.part_asking.take().expect("it was there");
                self.send_part(job, size);
            }
            Some(false) => {
                let (job, _) = self.part_asking.take().expect("it was there");
                self.not_sent(&job.file, job.part);
            }
            None => return,
        }
        // There can be another one to ask about.
        ui.ctx().request_repaint();
    }

    /// Adds what was looked into, and passes on what the other modes have to say.
    fn take_pages(&mut self, ctx: &egui::Context) {
        // Also for a mail that is opened before the mail window was first shown.
        self.mails.summarise = self.settings.mail_summary;
        self.mails.set_no_background(self.settings.mail_no_background);
        for why in self.mails.take() {
            self.message = Some((why, Instant::now()));
        }
        for ready in self.pages.take() {
            match ready {
                Ready::Add(files, to) => {
                    self.pasted.extend(files.iter().filter(|file| paste::is_pasted(file)).cloned());
                    // Only mails bring files in as single logos, with the sizes they ask for.
                    if to.mode == Mode::Single {
                        let sizes = files.iter().map(|file| to.sizes_of(file)).collect::<Vec<_>>();
                        self.single.add_in_sizes(files.into_iter().zip(sizes).collect());
                        // To see the new ones.
                        self.go_to(Mode::Single);
                    } else {
                        self.add_to(to.mode, files);
                    }
                }
                Ready::Unzipped(files, from_mail) => {
                    self.mails.has_come(&files);
                    self.bring_in(files, from_mail);
                }
                Ready::Problem(why) => self.message = Some((why, Instant::now())),
            }
        }
        for transfer in std::mem::take(&mut self.mails.wanted) {
            self.download(ctx, &transfer);
        }
        let come: Vec<Vec<PathBuf>> = self.downloading.iter().filter_map(|waiting| waiting.come.try_recv().ok()).collect();
        for files in come.into_iter().filter(|files| !files.is_empty()) {
            self.message = None;
            self.downloading.clear();
            self.go_to_tab(Mode::Bleed);
            self.drop_files(files);
        }
        if let Some(sent) = self.vectors.sent.take() {
            self.message = None;
            self.move_to_mode(sent);
        }
        let said = self.single.message.take().or_else(|| self.vectors.message.take());
        if let Some(text) = said.or_else(|| self.ai.message.take()) {
            self.message = Some((text, Instant::now()));
        }
    }

    /// Opens the page of a download in the browser, and adds the files once they are there.
    fn download(&mut self, ctx: &egui::Context, transfer: &transfer::Transfer) {
        let watch = transfer::Watch::new(transfer::downloads(), transfer);
        let (tell, come) = std::sync::mpsc::channel();
        let wanted = Arc::new(AtomicBool::new(true));
        self.downloading.push(Downloading { come, wanted: wanted.clone() });
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tell.send(watch.wait(|| wanted.load(Ordering::Relaxed)));
            ctx.request_repaint();
        });
        ai_mode::open_web_page(&transfer.link);
        self.message = Some(("The page opens in your browser. The files come in here once they are downloaded".into(), Instant::now()));
    }

    /// Adds what is on the clipboard and shows it.
    fn paste(&mut self) {
        let files = match paste() {
            Ok(Pasted::Files(files)) => files,
            Ok(Pasted::Image(file)) => vec![file],
            Err(why) => {
                self.message = Some((why, Instant::now()));
                return;
            }
        };
        self.drop_files(files);
    }

    /// Takes files that are dropped on the window, and shows that they can be.
    fn take_dropped(&mut self, ui: &Ui) {
        while let Some(news) = self.incoming.as_ref().and_then(|incoming| incoming.try_recv().ok()) {
            match news {
                News::Over(files) => (self.held, self.dropped_in) = (Some(files), None),
                News::At([x, y]) => {
                    let scale = ui.ctx().pixels_per_point();
                    let window = ui.input(|i| i.viewport().inner_rect).map_or(Pos2::ZERO, |rect| rect.min);
                    self.held_at = Some(egui::pos2(x as f32 / scale - window.x, y as f32 / scale - window.y));
                }
                // Also when it is dropped, before it comes.
                News::Left => (self.held, self.held_at, self.dropped_in) = (None, None, self.drop_over.take()),
                News::Fetching => self.fetching += 1,
                News::Here(files) => {
                    self.fetching = self.fetching.saturating_sub(1);
                    let text = match () {
                        () if files.is_empty() => "Couldn't get that file. Save it in a folder first, then drop it here",
                        () if self.page.is_some() => "Added. Close the settings to see it",
                        () => "",
                    };
                    self.message = (!text.is_empty()).then(|| (text.into(), Instant::now()));
                    if !files.is_empty() {
                        if let Some(mode) = self.dropped_in.take() {
                            self.go_to_tab(mode);
                        }
                        self.drop_files(files);
                    }
                }
            }
        }
        if self.fetching > 0 {
            self.message = Some(("Getting the file…".into(), Instant::now()));
        } else if self.mails.reading > 0 {
            self.message = Some(("Reading the mail…".into(), Instant::now()));
        } else if self.pages.is_slow() {
            self.message = Some((READING.into(), Instant::now()));
        } else if self.message.as_ref().is_some_and(|(text, _)| text == READING) {
            self.message = None;
        }
        if let Some(files) = &self.held {
            let modes: Vec<(&str, bool)> = Mode::TABS.iter().map(|&(mode, name)| (name, mode == self.mode.tab())).collect();
            let over = show_drop(ui, files, self.held_at, &modes);
            self.drop_over = over.map(|at| Mode::TABS[at].0);
        } else {
            self.drop_over = None;
        }
    }

    /// Pastes when the keys go down, unless something is being typed.
    fn watch_paste_keys(&mut self, ui: &Ui) {
        let down = ui.input(|i| i.focused) && paste::keys_are_down();
        if down && !self.pasting && self.page.is_none() && !self.pages.is_asking() && !self.mails.is_asking() && !ui.ctx().text_edit_focused() {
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
        self.batch += 1;
        for path in files.iter().cloned() {
            let status = match is_image(&path) || is_pdf(&path) {
                true => Status::Waiting,
                false => Status::Unreadable("This kind of file can't be used".into()),
            };
            if let Some(item) = self.items.iter_mut().find(|item| item.path == path) {
                item.check_file();
                item.status = status;
                continue;
            }
            self.items.push(Item {
                path,
                status,
                stamp: None,
                before: None,
                logos: None,
                fixes: Vec::new(),
                found: Vec::new(),
                fixed_by_all: Vec::new(),
                looking_back: Vec::new(), outlines: Vec::new(), lassos: Vec::new(),
                after: None,
                area: None,
                mask: None,
                cards: None,
                thumb: None,
                progress: None,
                loaded: false,
                batch: self.batch,
                used: 0,
                pieces: None,
            });
            // Their logos with bad bleed come at the top.
            (self.move_to, self.anchor) = (Some(0.0), None);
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

    fn choose(&mut self) {
        let title = match self.mode {
            Mode::Bleed => "Choose artwork",
            Mode::Single => "Choose logos",
            Mode::Vector | Mode::Ai => "Choose images",
        };
        if let Some(files) = choose_files(title) {
            self.drop_files(files);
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

    /// The bleed in millimetres for a file.
    fn bleed_of(&self, file: &Path) -> f32 {
        self.bleeds()(file)
    }

    /// The same, without holding on to the app.
    fn bleeds(&self) -> impl Fn(&Path) -> f32 + Copy + 'static {
        let wanted = self.wanted;
        move |_: &Path| wanted
    }

    /// The file to get ready next: of those added last, the first one after the file on the
    /// screen, as that is the one looked at next.
    fn next_in_line(&self, can: impl Fn(&Item) -> bool) -> Option<usize> {
        let here = self.items.iter().position(|i| Some(&i.path) == self.selected.as_ref());
        let after = |at: usize| here.is_some_and(|here| at > here);
        let all = self.items.iter().enumerate().filter(|(_, i)| can(i));
        all.max_by_key(|(at, i)| (i.batch, after(*at), std::cmp::Reverse(*at))).map(|(at, _)| at)
    }

    /// Opens the file on screen first, then the others, so that they are ready
    /// when they are clicked.
    fn open_next(&mut self) {
        if self.opening.is_some() || self.saving {
            return;
        }
        let bleed_of = self.bleeds();
        let mut open = self.items.iter().filter(|i| i.before.is_some()).count();
        // Asking Windows takes a moment, so only if there is something to open.
        let wants_room = self.items.iter().any(|i| i.before.is_none() && i.needs_work(bleed_of(&i.path)));
        let room = if cfg!(test) || !wants_room { self.room } else { self.room.min(room_now(open)) };
        let on_screen =
            self.items.iter().position(|i| Some(&i.path) == self.selected.as_ref() && i.needs_work(bleed_of(&i.path)));
        let next = on_screen.or_else(|| {
            let can = |i: &Item| i.needs_work(bleed_of(&i.path)) && (i.before.is_some() || open < room);
            self.next_in_line(can)
        });
        let Some(next) = next else { return self.look_at_next() };
        while self.items[next].before.is_none() && open >= room {
            // Make room by closing the one that was looked at longest ago.
            let oldest = self.items.iter_mut().filter(|i| i.before.is_some()).min_by_key(|i| i.used);
            if let Some(item) = oldest {
                item.close();
            }
            open -= 1;
        }
        let item = &mut self.items[next];
        let wanted = bleed_of(&item.path);
        if item.before.is_none() {
            item.stamp = stamp(&item.path);
            self.patches.retain(|(file, ..)| *file != item.path);
        }
        self.opening = Some(item.path.clone());
        if let Some(fix) = item.next_fix(wanted)
            && let Some(before) = item.original()
        {
            let file = item.path.clone();
            let made = self.patches.iter().position(|(path, bleed, of, _)| *path == file && *bleed == wanted && *of == fix);
            if let Some(made) = made {
                // It was shown a moment ago.
                let (file, bleed, fix, patch) = self.patches.remove(made);
                self.show_change(file, bleed, fix, patch);
                return;
            }
            let lassos = item.lassos_on(fix);
            let _ = self.commands.send(Command::Change { file, bleed: wanted, before, fix, lassos });
            return;
        }
        item.progress = match item.before {
            None => Progress::new("Opening…", 0.0, 0.65, 2.5),
            Some(_) => Progress::new("Adding bleed…", 0.0, 1.0, 0.7),
        };
        let _ = self.commands.send(Command::Prepare {
            file: item.path.clone(),
            bleed: wanted,
            fixes: item.shown_fixes(),
            lassos: item.shown_lassos(),
            before: item.original(),
            mask: item.mask.clone(),
            look: item.cards.is_none(),
            keep_rgb: self.settings.saving.keep_rgb,
        });
    }

    /// Puts the new bleed of a logo on its sheet.
    fn show_change(&mut self, file: PathBuf, bleed: f32, fix: Fix, patch: bleed::Patch) {
        self.opening = None;
        if let Some(after) = self.items.iter_mut().find(|i| i.path == file).and_then(|item| item.after.as_mut())
            && after.bleed == bleed
        {
            after.picture.change(&patch);
            set_fix(&mut after.fixes, fix);
        }
        self.patches.push((file, bleed, fix, patch));
        let mut total = 0;
        let size = |patches: &Patches, at: usize| patches[at].3.pixels.len();
        let first = (0..self.patches.len()).rev().find(|&at| {
            total += size(&self.patches, at);
            total > KEEP_PATCHES
        });
        self.patches.drain(..first.map_or(0, |at| at + 1));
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
            match self.is_for_single_bar(&event) {
                true => self.take_for_single_bar(event),
                false => self.take(event),
            }
        }
    }

    fn take(&mut self, event: Event) {
        {
            match event {
                Event::Before(path, original, bad) => {
                    if let Some(item) = self.items.iter_mut().find(|i| i.path == path)
                        && item.before.is_none()
                    {
                        item.thumb = Some(Thumb::new(&*original.preview));
                        item.before = Some(Picture::new(original.preview));
                        item.logos = Some(original.logos);
                        item.progress = Progress::new("Tracing…", 0.65, 0.8, 0.5);
                        if item.cards.is_none() {
                            item.cards = bad.map(Card::all);
                        }
                    }
                }
                Event::Looked(path, bad, thumb) => {
                    self.opening = None;
                    if let Some(item) = self.items.iter_mut().find(|i| i.path == path) {
                        item.cards = Some(Card::all(bad));
                        item.thumb = Some(thumb);
                        (item.loaded, item.progress) = (true, None);
                    }
                }
                Event::CutOut { file, bleed, side, cut_out } => {
                    self.cutting = false;
                    if let Some(item) = self.items.iter_mut().find(|i| i.path == file)
                        && let Some(card) = item.cards.iter_mut().flatten().find(|card| card.has(side.logo()))
                    {
                        card.take(bleed, side, cut_out);
                    }
                }
                Event::AutoFix { file, bleed, logo, fix } => {
                    self.finding = None;
                    if let Some(item) = self.items.iter_mut().find(|i| i.path == file)
                        && let Some(card) = item.cards.iter_mut().flatten().find(|card| card.has(logo))
                    {
                        card.answers.retain(|answer| answer.0 != logo);
                        card.answers.push((logo, bleed, fix));
                    }
                    let wants_it = |(path, all): &(PathBuf, Vec<Fix>)| *path == file && all[0].logo == logo;
                    if bleed == self.bleed_of(&file) && self.fixing.as_ref().is_some_and(wants_it) {
                        self.use_auto_fix(fix);
                    }
                }
                Event::Outline { file, logo, colour } => {
                    self.finding = None;
                    if let Some(item) = self.items.iter_mut().find(|i| i.path == file) {
                        item.outlines.push((logo, colour));
                    }
                }
                Event::After(path, bleed, fixes, preview, area) => {
                    self.opening = None;
                    if let Some(item) = self.items.iter_mut().find(|i| i.path == path) {
                        item.area = area;
                        item.after = Some(After { bleed, fixes, picture: Picture::new(preview) });
                        (item.loaded, item.progress) = (true, None);
                    }
                }
                Event::Changed { file, bleed, fix, patch } => self.show_change(file, bleed, fix, patch),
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

    /// Stops waiting for a colour if Escape is pressed, or if none is needed any more.
    fn watch_picking(&mut self, ui: &Ui) {
        let Some((file, logos)) = &self.picking else { return };
        let item = self.items.iter().find(|item| item.path == *file);
        let needed = item.is_some_and(|item| fix_for(&item.fixes, logos[0]).solid.is_some());
        let gone = self.mode != self.bar_mode() || self.page.is_some() || self.saving;
        if !needed || gone || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.picking = None;
        }
    }

    /// Fixes logos that look the same, or takes that away again.
    fn start_auto_fix(&mut self, at: usize, logos: &[usize]) {
        if self.fixing.is_some() || self.saving {
            return;
        }
        let bleed = self.bleed_of(&self.items[at].path);
        let item = &mut self.items[at];
        if fix_for(&item.fixes, logos[0]).solid.is_some() {
            self.message = Some((SOLID_IS_ON.into(), Instant::now()));
            return;
        }
        if item.is_found(logos[0]) {
            for &logo in logos {
                item.change(item.fix_before(logo));
                item.found.retain(|found| found.fix.logo != logo);
            }
            if self.settings.saving.bleed.bleed {
                item.status.save_again();
            }
            return;
        }
        let now = logos.iter().map(|&logo| fix_for(&item.fixes, logo)).collect();
        self.fixing = Some((item.path.clone(), now));
        // It may have been found already.
        let card = item.cards.iter().flatten().find(|card| card.has(logos[0]));
        let known = card.and_then(|card| card.answer(logos[0], bleed));
        if let Some(fix) = known {
            self.use_auto_fix(fix);
        }
    }

    /// Finds the settings for the logo that has to be fixed now. If there is none, for
    /// those in the bar, so that they are ready once they are asked for.
    fn find_next(&mut self) {
        if self.finding.is_some() || self.saving {
            return;
        }
        // The colour of an outline comes first, as its button is waiting for it.
        let outline = self.items.iter().find_map(|item| {
            let is_unknown = |fix: &&Fix| fix.solid.is_some_and(|solid| solid.colour.is_none()) && item.outline_of(fix.logo).is_none();
            let logo = item.fixes.iter().find(is_unknown)?.logo;
            Some((item.path.clone(), logo, item.artwork_of(logo)?))
        });
        if let Some((file, logo, from)) = outline {
            self.finding = Some((file.clone(), logo));
            let _ = self.finds.send(ForLogo::Outline { file, logo, from });
            return;
        }
        let bleed_of = self.bleeds();
        let next = match &self.fixing {
            Some((file, all)) => {
                let Some(item) = self.items.iter().find(|item| item.path == *file) else {
                    self.fixing = None;
                    return;
                };
                Some((item, all[0].logo))
            }
            // Also while other files are still being checked, so that each logo is ready soon after it shows up.
            None if self.cutting || self.settings.bad.auto == AutoFix::Pressed => None,
            // Fix all works even when the bar is out of sight.
            None if !self.bar_is_shown() && self.settings.bad.auto != AutoFix::All => None,
            None => {
                let cards = self.in_order().map(|(item, card)| (item, card.logo(), card));
                cards.filter(|(item, logo, card)| card.answer(*logo, bleed_of(&item.path)).is_none()).map(|(item, logo, _)| (item, logo)).next()
            }
        };
        let Some((item, logo)) = next else { return };
        let Some(from) = item.artwork_of(logo) else {
            self.fixing = None;
            return;
        };
        let file = item.path.clone();
        self.finding = Some((file.clone(), logo));
        let _ = self.finds.send(ForLogo::AutoFix { bleed: bleed_of(&file), file, logo, from });
    }

    /// With Fix all, uses the settings that were found for logos nobody changed yet.
    fn fix_all(&mut self, ctx: &egui::Context) {
        if self.settings.bad.auto != AutoFix::All || self.saving {
            return;
        }
        let bleed_of = self.bleeds();
        let mut changed = false;
        for item in &mut self.items {
            let wanted = bleed_of(&item.path);
            let Some(cards) = &item.cards else { continue };
            let ready: Vec<(Vec<usize>, Option<Fix>)> = cards
                .iter()
                .filter(|card| !item.fixed_by_all.contains(&card.logo()))
                .filter_map(|card| Some((card.logos(), card.answer(card.logo(), wanted)?)))
                .collect();
            for (logos, answer) in ready {
                item.fixed_by_all.extend(&logos);
                // What was changed by hand stays as it is.
                let untouched = logos.iter().all(|&logo| fix_for(&item.fixes, logo) == Fix::nothing(logo));
                let Some(fix) = answer.filter(|fix| untouched && *fix != Fix::nothing(fix.logo)) else { continue };
                for logo in logos {
                    let (fix, before) = (Fix { logo, ..fix }, Fix::nothing(logo));
                    item.found.retain(|found| found.fix.logo != logo);
                    item.found.push(Found { fix, before });
                    item.change(fix);
                }
                if self.settings.saving.bleed.bleed {
                    item.status.save_again();
                }
                changed = true;
            }
        }
        if changed {
            ctx.request_repaint();
        }
    }

    /// Does what was found to the logos that are waiting for it.
    fn use_auto_fix(&mut self, new: Option<Fix>) {
        let Some((file, before)) = self.fixing.take() else { return };
        let Some(item) = self.items.iter_mut().find(|item| item.path == file) else { return };
        let logo = before[0].logo;
        // Not if a slider was moved in the meantime.
        if self.saving || before.iter().any(|before| fix_for(&item.fixes, before.logo) != *before) {
            return;
        }
        let nothing = match new {
            None => "This logo has no streaks in its bleed",
            Some(fix) if fix == Fix::nothing(logo) => "No setting makes this bleed better",
            Some(_) if before.iter().all(|before| new == Some(Fix { logo, ..*before })) => {
                "These are already the best settings for this logo"
            }
            Some(fix) => {
                for before in before {
                    let fix = Fix { logo: before.logo, ..fix };
                    item.found.retain(|found| found.fix.logo != before.logo);
                    item.found.push(Found { fix, before });
                    item.change(fix);
                }
                if self.settings.saving.bleed.bleed {
                    item.status.save_again();
                }
                return;
            }
        };
        self.message = Some((nothing.into(), Instant::now()));
    }

    /// Whether one of these logos is waiting to be fixed.
    fn is_fixing(fixing: &Option<(PathBuf, Vec<Fix>)>, file: &Path, logo: usize) -> bool {
        fixing.as_ref().is_some_and(|(path, all)| path == file && all.iter().any(|fix| fix.logo == logo))
    }

    fn save(&mut self, which: impl Fn(&Item) -> bool) {
        let (bleed_of, saving) = (self.bleeds(), self.settings.saving.for_mode(0));
        let mut files = Vec::new();
        for item in self.items.iter_mut().filter(|item| which(item)) {
            item.check_file();
            let bleed = bleed_of(&item.path);
            files.push(ToSave {
                own: None,
                file: item.path.clone(),
                fixes: item.fixes.clone(),
                lassos: lasso::as_pixels(&item.lassos),
                before: item.original(),
                after: item
                    .after
                    .as_ref()
                    .filter(|after| !item.needs_work(bleed) && after.fixes == item.fixes)
                    .map(|after| after.picture.preview()),
                mask: item.mask.clone(),
            });
        }
        self.saving = true;
        let _ = self.commands.send(Command::Save { files, bleed: self.wanted, saving });
    }

    /// Remembers how the logos were fixed before a change, and Ctrl+Z goes back to that.
    fn undo_keys(&mut self, ui: &Ui) {
        // Once a slider or a held key is let go, so that one move is one step.
        let still = ui.input(|i| !i.pointer.any_down() && i.keys_down.is_empty());
        if still {
            for item in &self.items {
                let now = || (item.fixes.clone(), item.lassos.clone());
                let known = self.known_fixes.entry(item.path.clone()).or_insert_with(now);
                if known.0 != item.fixes || known.1 != item.lassos {
                    let (fixes, lassos) = std::mem::replace(known, now());
                    self.history.push((parts::undo_tick(), Step::Fixes(item.path.clone(), fixes, lassos)));
                }
            }
            self.known_fixes.retain(|path, _| self.items.iter().any(|item| item.path == *path));
            // What was chosen for saving and elsewhere, once nothing is being typed.
            if ui.ctx().memory(|m| m.focused().is_none()) {
                let now = (Box::new(undoable(&self.settings, &self.settings)), self.wanted);
                match &self.known_settings {
                    Some(known) if *known != now => {
                        let before = self.known_settings.replace(now).expect("there is one");
                        self.history.push((parts::undo_tick(), Step::Settings(before.0, before.1)));
                    }
                    Some(_) => {}
                    None => self.known_settings = Some(now),
                }
            }
            self.single.note_changes();
            self.vectors.note_changes();
            if self.history.len() > 200 {
                self.history.drain(..50);
            }
        }
        let editing = ui.ctx().memory(|m| m.focused().is_some()) || self.editor.is_on() || self.page.is_some();
        if editing || !ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z)) {
            return;
        }
        // The latest change: of the way of working on the screen, or of what is the same for all.
        let mine = |step: &Step| matches!(step, Step::Settings(..)) || self.mode == Mode::Bleed;
        let last = self.history.iter().rposition(|(_, step)| mine(step));
        let own = match self.mode {
            Mode::Single => self.single.last_change(),
            Mode::Vector => self.vectors.last_change(),
            Mode::Ai if self.shows_vector() => self.vectors.last_change(),
            Mode::Bleed | Mode::Ai => None,
        };
        let here = last.map(|at| self.history[at].0);
        match (own, here) {
            (Some(own), here) if here.is_none_or(|here| own > here) => match self.mode {
                Mode::Single => self.single.undo(),
                _ => self.vectors.undo(),
            },
            (_, Some(_)) => {
                let (_, step) = self.history.remove(last.expect("there is one"));
                self.undo_step(ui.ctx(), step);
            }
            _ => {}
        }
        ui.ctx().request_repaint();
    }

    /// Goes back to how it was before this.
    fn undo_step(&mut self, ctx: &egui::Context, step: Step) {
        match step {
            Step::Fixes(path, fixes, lassos) => {
                if let Some(item) = self.items.iter_mut().find(|item| item.path == path)
                    && (item.fixes != fixes || item.lassos != lassos)
                {
                    (item.fixes, item.lassos) = (fixes.clone(), lassos.clone());
                    self.known_fixes.insert(path.clone(), (fixes, lassos));
                    if self.selected.as_ref() != Some(&path) {
                        self.select(path);
                    }
                } else {
                    // Nothing changes for this one, so the one before it.
                    self.undo_further(ctx);
                }
            }
            Step::Settings(settings, bleed) => {
                let before = self.settings.saving.clone();
                self.settings = undoable(&settings, &self.settings);
                self.known_settings = Some((Box::new(undoable(&self.settings, &self.settings)), bleed));
                if (bleed - self.wanted).abs() > 0.001 {
                    (self.bleed, self.wanted) = (bleed, bleed);
                }
                if before != self.settings.saving {
                    self.save_again();
                }
                theme::wear(ctx, self.settings.theme, &self.settings.own_themes);
                self.keep_settings();
            }
            Step::Removed(removed) => {
                for (at, item) in removed {
                    let at = at.min(self.items.len());
                    self.known_fixes.insert(item.path.clone(), (item.fixes.clone(), item.lassos.clone()));
                    self.items.insert(at, item);
                }
                if let Some(path) = self.items.first().filter(|_| self.selected.is_none()).map(|item| item.path.clone()) {
                    self.select(path);
                }
            }
            Step::Edits(path, edits) => {
                if edit::set(&path, edits) {
                    self.reopen_everywhere(ctx, &path);
                }
            }
            Step::Joins(path, joins) => worker::set_joins(&path, joins),
        }
    }

    /// Undoes the step before, of this way of working.
    fn undo_further(&mut self, ctx: &egui::Context) {
        let mine = |step: &Step| matches!(step, Step::Settings(..)) || self.mode == Mode::Bleed;
        if let Some(at) = self.history.iter().rposition(|(_, step)| mine(step)) {
            let (_, step) = self.history.remove(at);
            self.undo_step(ctx, step);
        }
    }

    /// Takes files off the list in a way that Ctrl+Z can bring them back.
    fn remove_files(&mut self, which: impl Fn(&Item) -> bool) {
        let mut removed = Vec::new();
        let mut at = 0;
        let mut kept = Vec::new();
        for mut item in std::mem::take(&mut self.items) {
            if which(&item) {
                item.close();
                item.progress = None;
                removed.push((at, item));
            } else {
                kept.push(item);
            }
            at += 1;
        }
        self.items = kept;
        if !removed.is_empty() {
            self.history.push((parts::undo_tick(), Step::Removed(removed)));
        }
        if self.current().is_none() {
            (self.selected, self.logo) = (None, None);
            self.add(Vec::new());
        }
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
            if let Some(outer) = now.outer_rect.filter(|_| !window.maximised) {
                window.place = Some(outer.min.into());
            }
        });
    }

    /// Shows what is new once after an update, but not the first time the app is used.
    fn note_version(&mut self, kept: bool) {
        let version = env!("CARGO_PKG_VERSION");
        if self.settings.seen_version == version {
            return;
        }
        if kept {
            self.changelog = Some(changelog::new_since(&self.settings.seen_version));
        }
        self.settings.seen_version = version.into();
        self.keep_settings();
    }

    fn open_settings(&mut self) {
        self.page = Some(Page::new(self.settings.clone()));
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        let Some(mut page) = self.page.take() else { return };
        let before = self.settings.clone();
        let example = Path::new(r"C:\Artwork\Cat - original.pdf");
        let artwork = self.on_screen().unwrap_or(example).to_owned();
        let close = page.show(ui, &mut self.settings, &artwork, self.problem.as_deref());
        page.unsaved |= self.settings != before;
        read::set_pms_100_white(self.settings.saving.pms_100_white);
        settings::set_made_endings(&self.settings.saving);
        let white = self.settings.saving.pms_100_white != before.saving.pms_100_white;
        if self.settings.saving.keep_rgb != before.saving.keep_rgb || white {
            self.open_again(ui.ctx());
            self.single.open_again(ui.ctx());
        }
        // Not for every step of a colour that is being dragged.
        if page.unsaved && (close || !ui.input(|i| i.pointer.any_down())) {
            page.unsaved = false;
            self.keep_settings();
        }
        if !close {
            self.page = Some(page);
        } else if page.before.saving != self.settings.saving {
            self.save_again();
            self.single.save_again();
            self.vectors.save_again();
        }
    }

    /// Opens every file again, with the other kind of colours. What was done to the
    /// logos stays.
    fn open_again(&mut self, ctx: &egui::Context) {
        // Whatever is still being made has the old colours, and goes nowhere.
        self.start_workers(ctx);
        self.patches.clear();
        for item in &mut self.items {
            item.close();
            item.looking_back.clear();
            item.outlines.clear();
            (item.cards, item.thumb, item.progress, item.loaded) = (None, None, None, false);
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
        self.closed = None;
    }

    /// Which of the modes are saving.
    fn all_saving(&self) -> [bool; 3] {
        [self.saving, self.single.saving, self.vectors.saving]
    }

    /// Closes what was saved by the modes that were saving and are done now.
    fn close_saved(&mut self, before: [bool; 3]) {
        let now = self.all_saving();
        let saving = &self.settings.saving;
        let close = [saving.bleed.close, saving.single.close, saving.vector.close];
        let done = |mode: usize| close[mode] && before[mode] && !now[mode];
        let mut count = 0;
        if done(0) {
            let (saved, made) = count_saved(self.items.iter().map(|item| &item.status));
            self.closed = made.or(self.closed.take());
            self.take_off(|item| matches!(item.status, Status::Saved(_)));
            count += saved;
        }
        if done(1) {
            count += self.single.close_saved();
        }
        if done(2) {
            count += self.vectors.close_saved();
        }
        if count > 0 {
            let files = if count == 1 { "1 file".into() } else { format!("{count} files") };
            self.message = Some((format!("Saved and closed {files}"), Instant::now()));
        }
    }

    /// Takes these off the list. The files themselves stay where they are.
    fn take_off(&mut self, which: impl Fn(&Item) -> bool) {
        self.items.retain(|item| !which(item));
        if self.current().is_none() {
            (self.selected, self.logo) = (None, None);
            self.add(Vec::new());
        }
    }

    // --------------------------------------------------------------- screens

    /// The two parts of the program, what to show, and how close.
    fn header(&mut self, ui: &mut Ui, empty: bool) {
        let frame = Frame::new().fill(look(ui).header).inner_margin(Margin::symmetric(16, 0));
        egui::Panel::top("header").resizable(false).exact_size(HEADER).frame(frame).show(ui, |ui| {
            let whole = ui.max_rect();
            let part = |layout| UiBuilder::new().max_rect(whole).layout(layout);

            let left = &mut ui.new_child(part(Layout::left_to_right(Align::Center)));
            left.spacing_mut().item_spacing.x = 20.0;
            let mut places = Vec::new();
            let dragged = parts::dragged(left.ctx());
            for (mode, name) in Mode::TABS {
                let response = tab(left, name, self.mode.tab() == mode);
                if response.clicked() {
                    self.go_to_tab(mode);
                }
                // Files dragged from a list can be let go here.
                if dragged.as_ref().is_some_and(|dragged| dragged.from.tab() != mode)
                    && left.input(|i| i.pointer.latest_pos()).is_some_and(|at| response.rect.expand(6.0).contains(at))
                {
                    left.painter().rect_stroke(response.rect.expand(5.0), 2.0, Stroke::new(2.0, look(left).accent), egui::StrokeKind::Outside);
                }
                places.push((response.rect, mode));
            }
            parts::note_tabs(left.ctx(), places);

            let right = &mut ui.new_child(part(Layout::right_to_left(Align::Center)));
            let saving = self.saving || self.single.saving || self.vectors.saving;
            if right.add_enabled(!saving, Button::new("Settings")).clicked() {
                self.open_settings();
            }
            let about = concat!("What changed in each version. This is Bleed Maker ", env!("CARGO_PKG_VERSION"));
            if right.add(Button::new("What's new")).on_hover_text(about).clicked() {
                self.changelog = Some(1);
            }
            self.updates.button(right);
            if empty {
                return;
            }
            if self.editor.is_on() {
                self.editor.view_buttons(right);
                look::backdrop_controls(right, &mut self.settings.backdrop);
                ui.painter().text(whole.center(), egui::Align2::CENTER_CENTER, self.editor.title(), egui::FontId::proportional(14.0), look(ui).ink);
                return;
            }
            if self.mode == Mode::Single {
                let (count, shown) = (self.single_bar_count(), self.settings.bad.single);
                let text = if count > 0 && !shown { format!("Bad bleed ({count})") } else { "Bad bleed".into() };
                let about = "Shows the worst spots in the bleed of the logo on screen";
                if choice(right, &text, shown).on_hover_text(about).clicked() {
                    self.settings.bad.single = !shown;
                    self.keep_settings();
                }
                self.single.view_buttons(right);
                look::backdrop_controls(right, &mut self.settings.backdrop);
                self.single.choose_shown(ui, &self.settings);
                return;
            }
            if self.shows_vector() {
                self.vectors.view_buttons(right);
                look::backdrop_controls(right, &mut self.settings.backdrop);
                self.vectors.choose_shown(ui, &self.settings);
                return;
            }
            if self.mode == Mode::Ai {
                self.ai.header(right, ui, &mut self.settings.backdrop);
                return;
            }
            if self.mode == Mode::Vector {
                self.vectors.view_buttons(right);
                look::backdrop_controls(right, &mut self.settings.backdrop);
                self.vectors.choose_shown(ui, &self.settings);
                return;
            }
            let (count, shown) = (self.count_cards(), self.settings.bad.shown);
            let text = if count > 0 && !shown { format!("Bad bleed ({count})") } else { "Bad bleed".into() };
            let about = "Shows the logos with streaks in their bleed, from every file";
            if choice(right, &text, shown).on_hover_text(about).clicked() {
                self.settings.bad.shown = !shown;
                self.card = None;
            }
            let size = self.current().and_then(|item| item.before.as_ref()).map(Picture::size);
            view_buttons(right, &mut self.view, size);
            look::backdrop_controls(right, &mut self.settings.backdrop);
            let all = [
                (Shown::Bleed, "With bleed", String::new()),
                (Shown::Mask, "Mask path", hint(self.settings.path)),
                (Shown::Original, "Original", hint(self.settings.original)),
            ];
            choices(ui, &mut self.shown, &all);
        });
    }

    /// An empty sheet, for when there are no files yet.
    fn welcome(&mut self, ui: &mut Ui) {
        let (title, about) = match self.mode {
            Mode::Bleed => ("Drop your artwork here", "PDFs or images, before any bleed is added."),
            Mode::Single => ("Drop your logo here", "A PDF or an image of one logo, to make in one or more sizes."),
            Mode::Vector => ("Drop your images here", "PNG, JPG and other images, or PDFs, to turn into shapes."),
            Mode::Ai => ("Drop your images here", "Logos to clean up with Google's image AI, turn into vectors or give an outline."),
        };
        let look = look(ui);
        let space = ui.max_rect();
        let sheet = Rect::from_center_size(space.center(), vec2(560.0, 380.0).min(space.size() - vec2(100.0, 100.0)));
        let sheet = Rect::from_min_max(sheet.min.round(), sheet.max.round());
        ui.painter().rect_filled(sheet, 0.0, look.panel);
        look::crop_marks(ui.painter(), sheet, look.marks);
        ui.scope_builder(UiBuilder::new().max_rect(sheet).layout(Layout::top_down(Align::Center)), |ui| {
            ui.add_space((sheet.height() - 230.0) / 2.0);
            ui.label(bold(title, 22.0));
            ui.add_space(2.0);
            ui.label(RichText::new(about).weak());
            ui.add_space(18.0);
            if ui.add(primary(ui, "Choose files").min_size(vec2(180.0, 42.0))).clicked() {
                self.choose();
            }
            ui.add_space(2.0);
            if ui.add(Button::new("Paste").min_size(vec2(180.0, 34.0))).on_hover_text(PASTE_HINT).clicked() {
                self.paste();
            }
            let closed = match self.mode {
                Mode::Bleed => &self.closed,
                Mode::Single => &self.single.closed,
                Mode::Vector => &self.vectors.closed,
                Mode::Ai => &None,
            };
            if let Some(made) = closed {
                ui.add_space(2.0);
                if ui.add(Button::new("Show saved files").min_size(vec2(180.0, 34.0))).clicked() {
                    show_in_folder(made);
                }
            }
        });
    }

    /// Add bleed: the files with alignment marks beside those without, and below them how the
    /// side with the file on the screen is saved.
    fn side(&mut self, ui: &mut Ui) {
        let [add, paste] = add_buttons(ui);
        if add {
            self.choose();
        }
        if paste {
            self.paste();
        }
        ui.add_space(4.0);
        let busy = self.saving || self.single.saving;
        let statuses = self.items.iter().map(|item| &item.status).chain(self.single.statuses());
        match list_header(ui, statuses, &mut self.clearing, busy) {
            Some(Clearing::All) => {
                self.remove_files(|_| true);
                self.clear();
                self.single.clear_all();
            }
            Some(Clearing::Saved) => {
                self.remove_files(|item| matches!(item.status, Status::Saved(_)));
                self.single.clear_saved();
            }
            None => {}
        }
        let marks_side = self.mode == Mode::Bleed;
        let footer_height = match marks_side {
            true => self.bleed_footer().height(),
            false => self.single.footer(&mut self.settings).height(),
        };
        let room = (ui.available_height() - footer_height).max(100.0);
        let counts = [self.items.len(), self.single.len()];
        let mut cleared = [false; 2];
        let (mine, single) = parts::two_lists(ui, room, counts, marks_side, busy, &mut cleared, |ui, height, left| match left {
            true => self.marks_list(ui, height, marks_side),
            false => self.single.list(ui, &self.settings, height, !marks_side),
        });
        if cleared[0] {
            self.remove_files(|_| true);
            self.clear();
        }
        if cleared[1] {
            self.single.clear_all();
        }
        let trim = self.settings.saving.single.trim;
        let pressed = match marks_side {
            true => self.bleed_footer().show(ui),
            false => self.single.footer(&mut self.settings).show(ui),
        };
        // Picking a file on the other side shows that side.
        if let Some(Picked::Select(path)) = &mine {
            self.go_to(Mode::Bleed);
            self.select(path.clone());
        } else {
            self.marks_picked(mine);
        }
        if let Some(Picked::Select(path)) = &single {
            self.go_to(Mode::Single);
            self.single.select(path.clone());
        } else {
            let wishes = self.single.picked(single, &self.settings);
            self.grant(wishes);
        }
        if marks_side {
            self.marks_pressed(&pressed);
        } else if self.single.pressed(&pressed, trim, &self.settings) {
            self.keep_settings();
        }
    }

    /// How files with alignment marks are saved.
    fn bleed_footer(&mut self) -> Footer<'_> {
        let this = self.current().is_some_and(|item| item.status.can_save());
        let saved = self.items.iter().rev().find_map(|i| match &i.status {
            Status::Saved(made) => made.first().map(PathBuf::as_path),
            _ => None,
        });
        let saving = &mut self.settings.saving;
        Footer {
            saving: self.saving,
            waiting: self.items.iter().filter(|item| item.status.can_save()).count(),
            output: &mut saving.bleed,
            as_image: None,
            apart: Some((&mut saving.apart, &mut saving.apart_files)),
            saved: saved.or(self.closed.as_deref()),
            this,
            hidden: &mut self.settings.hide_saving[0],
            bleed: Some(&mut self.bleed),
            keep_vector: Some(&mut saving.keep_vector),
            presets: None,
        }
    }

    /// The files with alignment marks. `shown` is whether the file on the screen is one of them.
    fn marks_list(&mut self, ui: &mut Ui, height: f32, shown: bool) -> Option<Picked> {
        let rows = self.items.iter().map(|item| Row {
            path: &item.path,
            status: &item.status,
            progress: item.progress.as_ref(),
            chosen: shown && self.selected.as_ref() == Some(&item.path),
            ready: item.loaded || matches!(item.status, Status::Unreadable(_)),
            thumb: item.thumb.as_ref(),
        });
        let options = ListOptions {
            height,
            backdrop: self.settings.backdrop,
            mode: Mode::Bleed,
            saving: self.saving,
            can_save: self.settings.saving.bleed.any(),
        };
        let mut none = Vec::new();
        let marked = if shown { &mut self.marked } else { &mut none };
        list(ui, &options, marked, rows)
    }

    fn marks_picked(&mut self, picked: Option<Picked>) {
        match picked {
            Some(Picked::Select(path)) => self.select(path),
            Some(Picked::Save(paths)) => {
                self.save(|item| paths.contains(&item.path) && !matches!(item.status, Status::Unreadable(_)));
            }
            Some(Picked::Remove(paths)) => self.remove_files(|item| paths.contains(&item.path)),
            Some(Picked::Move(paths, mode)) => {
                self.take_off(|item| paths.contains(&item.path));
                self.move_to_mode((paths, mode));
            }
            Some(Picked::Background(path)) => {
                self.go_to(Mode::Bleed);
                self.select(path);
                self.editor.kind = Kind::Background;
            }
            Some(Picked::Merge(paths)) => self.start_merging(paths),
            Some(Picked::Reorder(paths, before)) => parts::reorder(&mut self.items, &paths, before.as_deref(), |item| &item.path),
            Some(Picked::Send(..)) | None => {}
        }
    }

    fn marks_pressed(&mut self, pressed: &parts::Pressed) {
        if (self.bleed - self.wanted).abs() > 0.04 && !pressed.bleed_dragged {
            // Files already saved were made with the old width.
            self.wanted = self.bleed;
            self.settings.bleed_width = self.bleed;
            self.keep_settings();
            if self.settings.saving.bleed.bleed {
                self.save_again();
            }
        }
        if pressed.changed {
            self.keep_settings();
        }
        if pressed.again {
            self.save_again();
        }
        if pressed.save {
            self.save(|item| item.status.can_save());
        }
        if pressed.save_this
            && let Some(file) = self.selected.clone()
        {
            self.save(|item| item.path == file && item.status.can_save());
        }
    }

    fn preview(&mut self, ui: &mut Ui) {
        let (mut canvas, below) = Canvas::board(ui);
        // Dragging draws a lasso then, and with Shift a box around groups to join.
        let shift = ui.input(|i| i.modifiers.shift);
        let joining = self.settings.saving.apart && self.shown == Shown::Bleed && !self.lassoing;
        if !joining || !shift {
            self.boxing = None;
        }
        canvas.drags = !(self.lassoing && self.logo.is_some()) && !(joining && (shift || self.boxing.is_some()));
        // Shift joins logos into groups, so the pointer says so.
        if joining && shift && (canvas.response.hovered() || self.boxing.is_some()) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
        }
        status_line(ui, below, |ui| self.say_what_to_do(ui));
        self.space = canvas.space.size() * ui.ctx().pixels_per_point();
        let picking = self.picking.as_ref().is_some_and(|(file, _)| Some(file) == self.selected.as_ref());
        let shown_now = match () {
            () if picking || canvas.held(ui, self.settings.original) => Shown::Original,
            () if canvas.held(ui, self.settings.path) => Shown::Mask,
            () => self.shown,
        };
        let behind = self.settings.behind_path;
        let with_bleed = shown_now == Shown::Bleed || shown_now == Shown::Mask && behind == Behind::Bleed;
        let bleed = self.selected.as_deref().map_or(self.wanted, |file| self.bleed_of(file));
        let Some(item) = self.items.iter_mut().find(|i| Some(&i.path) == self.selected.as_ref()) else {
            return canvas.say(ui, "Drop or paste files here");
        };
        let is_rgb = item.before.as_ref().is_some_and(|before| before.preview().sheet().rgb);
        let shown = match &mut item.after {
            Some(after) if with_bleed => &mut after.picture,
            _ => match &mut item.before {
                Some(before) => before,
                None => return,
            },
        };
        let sheet = shown.size();
        let wheel_is_taken = self.logo.is_some() && self.wheel.is_some() && shown_now == Shown::Bleed;
        let spot = canvas.look(ui, &mut self.view, sheet, 16.0, !wheel_is_taken);
        let about = if is_rgb { " · 300 dpi · RGB" } else { " · 300 dpi · CMYK" };
        let trim = self.settings.saving.bleed.trim;
        let area = item.area.filter(|_| trim).map(|[left, top, right, bottom]| {
            Rect::from_min_max(Pos2::new(left as f32, top as f32), Pos2::new(right as f32, bottom as f32))
        });
        let area = area.unwrap_or(Rect::from_min_size(Pos2::ZERO, sheet));
        canvas.marks(ui, spot, area, about);
        let painter = canvas.painter_on(ui, &mut self.checkers, area, spot);
        let path_only = shown_now == Shown::Mask && item.mask.is_some() && behind == Behind::Nothing;
        if !path_only {
            shown.draw(&painter, spot.centre, spot.middle, spot.zoom);
        }
        if shown_now == Shown::Mask
            && let Some(mask) = &item.mask
        {
            picture::draw_path(&painter, mask, spot.centre, spot.middle, spot.zoom);
        }
        let scale = ui.ctx().pixels_per_point();
        if picking {
            if canvas.response.clicked()
                && let (Some(pointer), Some(before)) = (canvas.response.interact_pointer_pos(), &item.before)
            {
                let (place, preview) = (spot.on_sheet(pointer, scale), before.preview());
                let on_sheet = place.x >= 0.0 && place.y >= 0.0 && place.x < sheet.x && place.y < sheet.y;
                let at = place.y as usize * preview.sheet().width + place.x as usize;
                if on_sheet
                    && let Some(colour) = plain_colour(preview.sheet().visible(at))
                    && let Some((_, logos)) = self.picking.take()
                {
                    for logo in logos {
                        let fix = fix_for(&item.fixes, logo);
                        item.change(Fix { solid: fix.solid.map(|solid| Solid { colour: Some(colour), ..solid }), ..fix });
                    }
                    if self.settings.saving.bleed.bleed {
                        item.status.save_again();
                    }
                    ui.ctx().request_repaint();
                }
            }
            return canvas.show_cursor(CursorIcon::Crosshair);
        }
        if shown_now != Shown::Bleed || item.after.is_none() || self.saving {
            return canvas.show_cursor(CursorIcon::Grab);
        }
        let Some(logos) = item.logos.clone() else { return canvas.show_cursor(CursorIcon::Grab) };

        // The lassos, and a new one while it is drawn.
        let lassoing = self.lassoing && self.logo.is_some();
        let to_window = |[x, y]: [f32; 2]| spot.in_window(vec2(x, y), scale);
        let painter = ui.painter().with_clip_rect(canvas.space);
        for lasso in &item.lassos {
            lasso::draw(ui, &painter, &lasso.points.iter().copied().map(to_window).collect::<Vec<_>>(), lassoing);
        }
        if lassoing {
            let lassos_were: Vec<usize> = item.lassos.iter().flat_map(|lasso| lasso.logos.clone()).collect();
            let to_sheet = |at: Pos2| {
                let on = spot.on_sheet(at, scale);
                Some([on.x.clamp(0.0, sheet.x), on.y.clamp(0.0, sheet.y)])
            };
            let opened = item.original();
            let edge = |points: &[[f32; 2]]| opened.as_ref().and_then(|opened| lasso::edge_colour(opened.preview.sheet(), points));
            // The colour of the artwork where it was clicked, for a lasso that waits for one.
            let clicked = canvas.response.clicked().then(|| canvas.response.interact_pointer_pos()).flatten().map(|pointer| {
                let (place, sheet) = (spot.on_sheet(pointer, scale), opened.as_ref()?.preview.sheet());
                let inside = place.x >= 0.0 && place.y >= 0.0 && place.x < sheet.width as f32 && place.y < sheet.height as f32;
                inside.then(|| plain_colour(sheet.visible(place.y as usize * sheet.width + place.x as usize))).flatten()
            });
            let mut changed = lasso::pick_colour(ui, &mut self.lasso_pick, &mut item.lassos, clicked);
            let drawn = lasso::track(&mut self.drawing, &canvas.response, canvas.is_moving(ui), to_sheet, to_window);
            if let Some(points) = drawn.filter(|points| lasso::is_drawn(points, 16.0)) {
                let on = Item::logos_under(&logos, &points, bleed);
                item.lassos.push(lasso::new_lasso(points.clone(), edge(&points), on));
                changed = true;
            }
            if let Some(points) = &self.drawing {
                lasso::draw_unfinished(ui, &painter, points.iter().copied().map(to_window).collect());
            } else {
                let in_window = |lasso: &Lasso| lasso.points.iter().copied().map(to_window).collect();
                changed |= lasso::settings(ui, "sheet", canvas.space, &mut item.lassos, &mut self.lasso_pick, in_window, |lasso| edge(&lasso.points));
            }
            if changed {
                let now = item.lassos.iter().flat_map(|lasso| lasso.logos.clone());
                item.lassos_changed(lassos_were.into_iter().chain(now).collect::<std::collections::BTreeSet<_>>());
                if self.settings.saving.bleed.bleed {
                    item.status.save_again();
                }
                ui.ctx().request_repaint();
            }
        }

        // Click a logo to change its bleed, or beside them all to stop.
        let logo_at = |pointer| {
            let place = spot.on_sheet(pointer, scale);
            logos.near(place.x, place.y)
        };
        let over = canvas.response.hover_pos().filter(|_| !canvas.response.dragged()).and_then(logo_at);
        // With each logo in a group of its own, a box around each group. Shift and a click
        // join the one clicked before with this one.
        let apart = self.settings.saving.apart;
        let mut joined_now = false;
        if apart
            && let Some(after) = &item.after
        {
            let preview = after.picture.preview();
            if item.pieces.as_ref().is_none_or(|(of, _)| !std::ptr::eq(of.as_ptr(), Arc::as_ptr(&preview))) {
                let key = Arc::downgrade(&preview);
                let found = Arc::new(std::sync::Mutex::new(None));
                let (keep, ctx) = (found.clone(), ui.ctx().clone());
                std::thread::spawn(move || {
                    let pieces = worker::pieces_of(preview.sheet());
                    *keep.lock().unwrap_or_else(|broken| broken.into_inner()) = Some(pieces);
                    ctx.request_repaint();
                });
                item.pieces = Some((key, found));
            }
            let pieces = item.pieces.as_ref().and_then(|(_, found)| found.lock().unwrap_or_else(|broken| broken.into_inner()).clone());
            if let Some(pieces) = pieces {
                let joins = worker::joins_of(&item.path);
                let groups = worker::join_pieces(pieces.clone(), &joins);
                let picked = self.group_pick.as_ref().filter(|(file, _)| *file == item.path).map(|(_, at)| *at);
                let picked_group = picked.and_then(|at| worker::group_at(&groups, at));
                let frame = ui.painter().with_clip_rect(canvas.space);
                let accent = look(ui).accent;
                let in_window = |area: [usize; 4]| {
                    let [left, top, right, bottom] = area.map(|v| v as f32);
                    let corners = [vec2(left, top), vec2(right, bottom)].map(|corner| spot.in_window(corner, scale));
                    Rect::from_points(&corners).expand(4.0)
                };
                for (number, group) in groups.iter().enumerate() {
                    let stroke = match picked_group == Some(number) {
                        true => Stroke::new(2.0, accent),
                        false => Stroke::new(1.0, accent),
                    };
                    let outline = |place: Rect| {
                        let line = [place.left_top(), place.right_top(), place.right_bottom(), place.left_bottom(), place.left_top()];
                        match picked_group == Some(number) {
                            true => {
                                frame.rect_stroke(place, 0.0, stroke, egui::StrokeKind::Outside);
                            }
                            false => frame.extend(egui::Shape::dashed_line(&line, stroke, 6.0, 4.0)),
                        }
                    };
                    // One box around it, unless that would go around another group too.
                    let crowded = groups.iter().enumerate().any(|(other, them)| other != number && them.parts.iter().any(|&part| worker::overlap(part, group.area)));
                    if group.parts.len() == 1 || !crowded {
                        outline(in_window(group.area));
                        continue;
                    }
                    // Else a box around each of its logos, and a line between them.
                    let places: Vec<Rect> = group.parts.iter().map(|&part| in_window(part)).collect();
                    places.iter().for_each(|&place| outline(place));
                    for pair in places.windows(2) {
                        let line = [pair[0].center(), pair[1].center()];
                        frame.extend(egui::Shape::dashed_line(&line, stroke, 6.0, 4.0));
                    }
                }
                if canvas.response.clicked()
                    && let Some(pointer) = canvas.response.interact_pointer_pos()
                {
                    let place = spot.on_sheet(pointer, scale);
                    let at = [place.x.max(0.0) as usize, place.y.max(0.0) as usize];
                    if let Some(group) = worker::group_at(&groups, at).map(|number| &groups[number]) {
                        let shift = ui.input(|i| i.modifiers.shift);
                        match picked {
                            Some(first) if shift && worker::group_at(&groups, first) != worker::group_at(&groups, at) => {
                                self.history.push((parts::undo_tick(), Step::Joins(item.path.clone(), joins.clone())));
                                let mut joins = joins;
                                joins.push(vec![first, at]);
                                worker::set_joins(&item.path, joins);
                                item.status.save_again();
                                joined_now = true;
                            }
                            // Shift and a click on a group that was joined splits it again.
                            _ if shift && group.parts.len() > 1 => {
                                self.history.push((parts::undo_tick(), Step::Joins(item.path.clone(), joins.clone())));
                                let rest = joins.iter().filter(|join| !join.iter().any(|&place| group.holds(place))).cloned().collect();
                                worker::set_joins(&item.path, rest);
                                item.status.save_again();
                                joined_now = true;
                            }
                            _ => {}
                        }
                        self.group_pick = Some((item.path.clone(), at));
                    }
                }
                // A box drawn with Shift joins all the groups with a logo in it.
                let response = &canvas.response;
                if response.drag_started() && ui.input(|i| i.modifiers.shift) && !self.lassoing {
                    let start = ui.input(|i| i.pointer.press_origin()).or(response.interact_pointer_pos());
                    self.boxing = start.map(|start| [start, start]);
                }
                if let Some([start, end]) = &mut self.boxing {
                    if let Some(pointer) = response.interact_pointer_pos().filter(|_| response.dragged()) {
                        *end = pointer;
                    }
                    let area = Rect::from_two_pos(*start, *end);
                    frame.rect_filled(area, 0.0, accent.gamma_multiply(0.12));
                    frame.rect_stroke(area, 0.0, Stroke::new(1.0, accent), egui::StrokeKind::Inside);
                    let [from, to] = [area.min, area.max].map(|corner| spot.on_sheet(corner, scale).to_pos2());
                    let inside = Rect::from_min_max(from, to);
                    let middle = |[left, top, right, bottom]: [usize; 4]| [(left + right) / 2, (top + bottom) / 2];
                    // The logos of every group the box catches, as they will be joined.
                    for group in &groups {
                        if group.parts.iter().any(|&part| {
                            let [x, y] = middle(part);
                            inside.contains(egui::pos2(x as f32, y as f32))
                        }) {
                            for &part in &group.parts {
                                frame.rect_filled(in_window(part), 2.0, accent.gamma_multiply(0.3));
                                frame.rect_stroke(in_window(part), 2.0, Stroke::new(2.0, accent), egui::StrokeKind::Outside);
                            }
                        }
                    }
                    if !response.dragged() {
                        let caught: Vec<[usize; 2]> = groups
                            .iter()
                            .filter_map(|group| group.parts.iter().map(|&part| middle(part)).find(|&[x, y]| inside.contains(egui::pos2(x as f32, y as f32))))
                            .collect();
                        if caught.len() > 1 {
                            let mut joins = worker::joins_of(&item.path);
                            self.history.push((parts::undo_tick(), Step::Joins(item.path.clone(), joins.clone())));
                            self.group_pick = Some((item.path.clone(), caught[0]));
                            joins.push(caught);
                            worker::set_joins(&item.path, joins);
                            item.status.save_again();
                        }
                        self.boxing = None;
                    }
                }
            }
        }
        if canvas.response.clicked()
            && !joined_now
            && !lassoing
            && let Some(pointer) = canvas.response.interact_pointer_pos()
        {
            (self.logo, self.wheel) = (logo_at(pointer), None);
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            // Lasso goes off first.
            match self.lassoing {
                true => (self.lassoing, self.drawing, self.lasso_pick) = (false, None, None),
                false => (self.logo, self.wheel) = (None, None),
            }
        }
        // A key turns something on for the logo under the pointer, and gives it
        // the mouse wheel. The same key again turns it off.
        let mut switch = None;
        if let Some(logo) = over.or(self.logo).filter(|_| !self.on_bar)
            && let Some(tool) = Tool::ALL.into_iter().find(|tool| canvas.pressed(ui, tool.key(&self.settings)))
        {
            if fix_for(&item.fixes, logo).solid.is_some() {
                self.logo = Some(logo);
                self.message = Some((SOLID_IS_ON.into(), Instant::now()));
            } else {
                let again = self.logo == Some(logo) && self.wheel == Some(tool);
                switch = Some((tool, !again));
                (self.logo, self.wheel, self.notches) = (Some(logo), (!again).then_some(tool), 0.0);
                self.card = None;
            }
        }
        let mut auto = None;
        if let Some(logo) = over.or(self.logo).filter(|_| !self.on_bar)
            && canvas.pressed(ui, self.settings.auto)
        {
            (self.logo, self.wheel, self.card) = (Some(logo), None, None);
            auto = Some(logo);
        }
        let mut look_back = None;
        if let Some(logo) = over.or(self.logo).filter(|_| !self.on_bar)
            && canvas.pressed(ui, self.settings.before)
        {
            look_back = Some((logo, Held::Key));
            self.logo = Some(logo);
        }
        let around = |logo: usize| {
            let [left, top, right, bottom] = logos.area(logo).map(|v| v as f32);
            let room = bleed / 25.4 * sheet::DPI as f32;
            let corners = [vec2(left - room, top - room), vec2(right + room, bottom + room)];
            Rect::from_points(&corners.map(|corner| spot.in_window(corner, scale))).expand(6.0)
        };
        let frame = ui.painter().with_clip_rect(canvas.space);
        let [chosen, pointed_at] = look::on_backdrop(ui, self.settings.backdrop);
        if let Some(logo) = over.filter(|_| over != self.logo) {
            look::corners(&frame, around(logo), 12.0, Stroke::new(1.5, pointed_at));
        }
        if let Some(logo) = self.logo {
            look::corners(&frame, around(logo), 12.0, Stroke::new(2.0, chosen));
            let before = fix_for(&item.fixes, logo);
            let mut after = before;
            let (back, fixed) = (item.looking_back.contains(&logo), item.is_fixed(logo));
            if let Some((tool, on)) = switch
                && tool.is_on(&after) != on
            {
                tool.switch(&mut after, on);
            }
            if let Some(tool) = self.wheel {
                self.notches += canvas.notches(ui);
                tool.turn(&mut after, &mut self.notches);
            }
            let fixing = Self::is_fixing(&self.fixing, &item.path, logo);
            let found = item.is_found(logo);
            let (outline, mut pick, mut lasso_on) = (item.outline_of(logo), false, self.lassoing);
            let after = canvas.bar(ui, |ui| {
                ui.horizontal(|ui| {
                    let name = |ui: &mut Ui, key: Hold| {
                        if matches!(key, Hold::Key(_)) {
                            ui.label(RichText::new(key.name()).weak());
                        }
                    };
                    if auto_button(ui, fixing, found, after.solid.is_some(), &self.settings) {
                        auto = Some(logo);
                    }
                    name(ui, self.settings.auto);
                    ui.add_space(8.0);
                    if before_button(ui, "Hold for before", fixed, back, &self.settings) {
                        look_back = Some((logo, Held::Button));
                    }
                    name(ui, self.settings.before);
                });
                ui.add_space(4.0);
                fix_controls(ui, after, &self.settings, self.wheel, None, outline, &mut pick, Some(&mut lasso_on))
            });
            if lasso_on != self.lassoing {
                (self.lassoing, self.drawing, self.wheel, self.lasso_pick) = (lasso_on, None, None, None);
            }
            if pick {
                self.picking = Some((item.path.clone(), vec![logo]));
            }
            self.wheel = self.wheel.filter(|tool| tool.is_on(&after) && after.solid.is_none());
            if after != before {
                item.change(after);
                if self.settings.saving.bleed.bleed {
                    item.status.save_again();
                }
                ui.ctx().request_repaint();
            }
        }
        let at = self.items.iter().position(|item| Some(&item.path) == self.selected.as_ref());
        if let Some((logo, held)) = look_back
            && let Some(at) = at
        {
            self.start_looking_back(ui.ctx(), at, vec![logo], held);
        }
        // The lasso of the sheet goes off with its logo. One in the bar stays.
        if self.logo.is_none() && self.lassoing {
            (self.lassoing, self.drawing, self.lasso_pick) = (false, None, None);
        }
        canvas.show_cursor(match () {
            () if lassoing => CursorIcon::Crosshair,
            () if over.is_some() => CursorIcon::PointingHand,
            () => CursorIcon::Grab,
        });
        if let Some(logo) = auto
            && let Some(at) = at
        {
            self.start_auto_fix(at, &[logo]);
        }
    }
}

const PICK_A_COLOUR: &str = "Click the colour you want, or press Escape";

/// For the keys and buttons that do nothing then.
const SOLID_IS_ON: &str = "Turn off Solid colour outline first";

const NOT_FIXED: &str = "Nothing was done to this logo yet";

/// The button that shows a logo without any fix while it is held.
fn before_button(ui: &mut Ui, name: &str, fixed: bool, back: bool, settings: &Settings) -> bool {
    let button = ui.add_enabled_ui(fixed, |ui| choice(ui, name, back)).inner;
    let button = button.on_hover_text(before_hint(settings));
    button.on_disabled_hover_text("For when something was done to this logo").is_pointer_button_down_on()
}

fn before_hint(settings: &Settings) -> String {
    format!("Shows it without any fix, for as long as you hold this. Or hold {} on it", settings.before.name())
}

/// What is held down to see logos as they were.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    Button,
    Key,
}

impl Held {
    fn is_held(self, ui: &Ui, settings: &Settings) -> bool {
        ui.input(|i| match self {
            Held::Button => i.pointer.primary_down(),
            Held::Key => settings.before.is_held(i),
        })
    }
}

impl App {
    /// Shows logos as they were before they were fixed, until this is let go.
    fn start_looking_back(&mut self, ctx: &egui::Context, at: usize, logos: Vec<usize>, held: Held) {
        if self.looking_back.is_some() {
            return;
        }
        let item = &mut self.items[at];
        if !logos.iter().any(|&logo| item.is_fixed(logo)) {
            self.message = Some((NOT_FIXED.into(), Instant::now()));
            return;
        }
        item.look_back(&logos, true);
        self.looking_back = Some((item.path.clone(), logos, held));
        ctx.request_repaint();
    }

    fn stop_looking_back(&mut self, ui: &Ui) {
        self.single.stop_looking_back(ui, &self.settings);
        let settings = &self.settings;
        if let Some((path, logos, _)) = self.looking_back.take_if(|(_, _, held)| !held.is_held(ui, settings))
            && let Some(item) = self.items.iter_mut().find(|item| item.path == path)
        {
            item.look_back(&logos, false);
        }
    }

    /// What is going on with the file on screen, or what can be done with it.
    fn say_what_to_do(&self, ui: &mut Ui) {
        let Some(item) = self.current() else { return };
        if self.picking.as_ref().is_some_and(|(file, _)| *file == item.path) {
            ui.label(PICK_A_COLOUR);
            return;
        }
        if !item.has_bleed(self.bleed_of(&item.path)) && !matches!(item.status, Status::Unreadable(_)) {
            ui.add(egui::Spinner::new().size(14.0));
            let text = match item {
                Item { before: Some(_), mask: None, .. } => "Tracing…",
                Item { before: Some(_), .. } => "Adding bleed…",
                _ => "Opening…",
            };
            ui.label(RichText::new(text).weak());
            return;
        }
        if self.shown != Shown::Bleed || item.after.is_none() {
            return;
        }
        let text = match (self.logo, self.wheel) {
            (Some(_), Some(tool)) => format!("Scroll to change {}, Escape when done", tool.name()),
            (Some(_), None) if self.lassoing => lasso::HINT.into(),
            (Some(_), None) => return,
            (None, _) => match Tool::ALL.map(|tool| tool.key(&self.settings)) {
                [Hold::Key(clean), Hold::Key(skip), Hold::Key(smooth)] => {
                    let [clean, skip, smooth] = [clean, skip, smooth].map(|key| key.name());
                    format!("Click a logo, or press {clean} to clean its edge, {skip} to skip it or {smooth} to smooth")
                }
                _ => "Click a logo to clean its edge or smooth its bleed".into(),
            },
        };
        ui.add(egui::Label::new(RichText::new(text).weak()).truncate());
    }
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Only how it looks, in case another copy of the app changed the rest.
        let _ = Settings {
            window: self.settings.window,
            bad: self.settings.bad,
            backdrop: self.settings.backdrop,
            ..Settings::load()
        }.save();
        for file in &self.pasted {
            paste::throw_away(file);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        theme::wear(ui.ctx(), self.settings.theme, &self.settings.own_themes);
        self.watch_window(ui);
        self.stop_looking_back(ui);
        self.watch_picking(ui);
        let saving = self.all_saving();
        self.take_news();
        self.sort_out();
        self.settle_side();
        self.single.work(&self.settings);
        self.single_bar_work(ui);
        self.vectors.work();
        self.ai.work();
        self.follow_touch_up();
        self.clean_parts(ui);
        self.take_pages(ui.ctx());
        self.close_saved(saving);
        self.use_tools(ui);
        self.make_card();
        self.open_next();
        self.find_next();
        self.fix_all(ui.ctx());
        self.take_dropped(ui);
        self.check_merging(ui.ctx());
        worker::hand_back_if_let_go();
        self.undo_keys(ui);

        self.watch_paste_keys(ui);
        self.show_message(ui);
        self.checkers.backdrop = self.settings.backdrop;
        let away = self.settings.mail_no_background;
        self.pages.show(ui, self.settings.backdrop, &mut self.settings.mail_no_background);
        if self.settings.mail_no_background != away {
            self.keep_settings();
        }
        if !self.pages.is_asking() {
            let backdrop = self.settings.backdrop;
            let mail_settings = |settings: &Settings| (settings.mail_summary, settings.mail_leaves_out.clone(), settings.mail_no_background);
            let before = mail_settings(&self.settings);
            let white = self.settings.saving.pms_100_white;
            self.mails.tabs = Mode::TABS.iter().map(|&(mode, name)| (name, mode == self.mode.tab())).collect();
            let (brought, target) = self.mails.show(ui, backdrop, &mut self.settings);
            if let Some(at) = self.mails.go_to.take() {
                self.go_to_tab(Mode::TABS[at].0);
            }
            if mail_settings(&self.settings) != before {
                self.keep_settings();
            }
            // Ticked in the mail: files that are open already are read again.
            if self.settings.saving.pms_100_white != white {
                read::set_pms_100_white(self.settings.saving.pms_100_white);
                self.keep_settings();
                self.open_again(ui.ctx());
                self.single.open_again(ui.ctx());
            }
            let shown: Vec<(PathBuf, Vec<PathBuf>)> = self.mails.references.drain(..).chain(self.ai.to_show.drain(..)).collect();
            if !shown.is_empty() {
                self.references.add(ui.ctx(), shown);
            }
            if !brought.is_empty() {
                match target {
                    // What was done to them on the way in stays. PDFs of more pages first ask
                    // which of them to bring in.
                    mail_pick::Target::Here => self.bring_in(brought, true),
                    mail_pick::Target::Bleed => {
                        self.pasted.extend(brought.iter().filter(|file| paste::is_pasted(file)).cloned());
                        self.pages.look_into(brought, pages::To { mode: Mode::Bleed, sizes: Vec::new(), from_mail: true });
                        self.go_to_tab(Mode::Bleed);
                    }
                    mail_pick::Target::Single(sizes) => {
                        self.pasted.extend(brought.iter().filter(|file| paste::is_pasted(file)).cloned());
                        self.pages.look_into(brought, pages::To { mode: Mode::Single, sizes, from_mail: true });
                    }
                }
            }
        }
        let on_screen = self.on_screen().map(Path::to_path_buf);
        self.references.show(ui.ctx(), on_screen.as_deref());
        if let Some(new) = self.changelog
            && changelog::show(ui, new)
        {
            self.changelog = None;
            // Escape closes only this, not the settings below it.
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        }

        let look = look(ui);
        let board = Frame::new().fill(look.board);
        if self.page.is_some() {
            let frame = Frame::new().fill(look.panel).inner_margin(24);
            egui::CentralPanel::default().frame(frame).show(ui, |ui| self.settings_page(ui));
            return;
        }
        let empty = self.items.is_empty() && self.single.is_empty() && self.vectors.is_empty() && self.ai.is_empty();
        self.header(ui, empty);
        // The key screen, or nothing added yet. Otherwise it has the same panels and tools as the others.
        if self.mode == Mode::Ai
            && let Some(wishes) = self.ai.alone(ui)
        {
            self.editor.kind = Kind::Move;
            self.grant(wishes);
            return;
        }
        if empty {
            self.editor.kind = Kind::Move;
            egui::CentralPanel::default().frame(board).show(ui, |ui| self.welcome(ui));
            return;
        }
        let panel = Frame::new().fill(look.panel).inner_margin(Margin::symmetric(16, 14));
        let files = egui::Panel::left("files").resizable(true).default_size(self.settings.files_width);
        let files = files.size_range(SIDE..=WIDEST_SIDE).frame(panel).show(ui, |ui| match self.mode {
            Mode::Bleed | Mode::Single => self.side(ui),
            Mode::Vector => {
                let wishes = self.vectors.side(ui, &mut self.settings);
                self.grant(wishes);
            }
            Mode::Ai => {
                let wishes = self.ai.side(ui, self.settings.backdrop);
                self.grant(wishes);
            }
        });
        let width = files.response.rect.width();
        if (width - self.settings.files_width).abs() > 0.5 {
            self.settings.files_width = width;
            self.files_moved = true;
        }
        // Kept once it is let go.
        if self.files_moved && !ui.input(|i| i.pointer.any_down()) {
            self.files_moved = false;
            self.keep_settings();
        }
        let tools = Frame::new().fill(look.panel).inner_margin(Margin::symmetric(6, 10));
        egui::Panel::left("tools").resizable(false).exact_size(TOOLS).frame(tools).show(ui, |ui| {
            let file = self.usable().map(Path::to_owned);
            self.editor.bar(ui, file.as_deref());
            self.colours_button(ui);
        });
        let controls = egui::Panel::right("controls").resizable(false).exact_size(290.0).frame(panel);
        if self.editor.is_on() {
            controls.show(ui, |ui| self.editor.controls(ui));
            if self.editor.inside_too != self.settings.background_inside {
                self.settings.background_inside = self.editor.inside_too;
                self.keep_settings();
            }
            // Colours can be changed with any tool.
            self.colour_panel(ui);
            let canvas = egui::CentralPanel::default().frame(board);
            canvas.show(ui, |ui| {
                let space = ui.available_rect_before_wrap();
                self.editor.preview(ui, &mut self.checkers, self.settings.original);
                // A merged file can be laid out again with any tool.
                self.merged_bar(ui, space);
            });
            return;
        }
        match self.mode {
            Mode::Bleed => self.show_bad_bar(ui),
            Mode::Single => {
                self.show_single_bar(ui);
                let keep = controls.show(ui, |ui| self.single.controls(ui, &mut self.settings)).inner;
                if keep {
                    self.keep_settings();
                }
            }
            Mode::Vector => {
                controls.show(ui, |ui| self.vectors.controls(ui));
                if self.vectors.smallest != self.settings.vector_smallest {
                    self.settings.vector_smallest = self.vectors.smallest;
                    self.keep_settings();
                }
            }
            Mode::Ai => {
                // The outline and vector beside the picture, and AI clean-up at the right edge,
                // both for the file on the screen. The panel shown first is the outer one.
                controls.show(ui, |ui| self.ai.controls(ui));
                let vector = egui::Panel::right("vector").resizable(false).exact_size(270.0).frame(panel);
                vector.show(ui, |ui| self.vector_panel(ui));
            }
        }
        self.colour_panel(ui);
        egui::CentralPanel::default().frame(board).show(ui, |ui| {
            let space = ui.available_rect_before_wrap();
            match self.mode {
                Mode::Bleed => self.preview(ui),
                Mode::Single => {
                    self.single.preview(ui, &self.settings, &mut self.checkers);
                    if let Some(every) = self.single.every_size.take() {
                        self.settings.every_size = every;
                        self.keep_settings();
                    }
                }
                Mode::Vector => self.vectors.preview(ui, &self.settings, &mut self.checkers),
                Mode::Ai if self.shows_vector() => self.vectors.preview(ui, &self.settings, &mut self.checkers),
                Mode::Ai => self.ai.preview_and_ask(ui, &self.settings, &mut self.checkers),
            }
            self.background_button(ui, space);
            self.merged_bar(ui, space);
        });
    }
}

// ---------------------------------------------------------------------- parts

/// What a merged file was made from, and how.
#[derive(Clone)]
struct Merged {
    files: Vec<PathBuf>,
    way: merge::Arrange,
    gap: f64,
}

/// The button that finds the settings for logos, or undoes that.
fn auto_button(ui: &mut Ui, fixing: bool, found: bool, solid: bool, settings: &Settings) -> bool {
    let (text, about) = match () {
        () if fixing => ("Fixing…", "Trying the settings"),
        () if found => ("Undo fix", "Takes the automatic settings away again"),
        () => ("Auto fix", "Finds the settings that take the streaks out of this logo's bleed"),
    };
    let button = ui.add_enabled(!fixing && !solid, Button::new(text).min_size(vec2(78.0, 0.0)));
    let button = if solid { button.on_disabled_hover_text(SOLID_IS_ON) } else { button };
    button.on_hover_text(format!("{about}. Or press {} on it", settings.auto.name())).clicked()
}

/// A tick for each thing that can be done for a logo, and a slider for how much.
/// Made to fit if there isn't much room. `outline` is the colour most of the edge has,
/// once that is known. Sets `pick` if a colour has to be picked from the picture.
fn fix_controls(
    ui: &mut Ui,
    before: Fix,
    settings: &Settings,
    wheel: Option<Tool>,
    room: Option<f32>,
    outline: Option<[u8; 3]>,
    pick: &mut bool,
    lasso: Option<&mut bool>,
) -> Fix {
    /// Room for the longest amount.
    const AMOUNT: f32 = 70.0;
    let mut fix = before;
    // An outline of one colour leaves nothing for the others to do.
    let free = fix.solid.is_none();
    let tick_for = |ui: &mut Ui, fix: &mut Fix, tool: Tool, about: &str| {
        let mut on = tool.is_on(fix);
        let ticked = ui.add_enabled_ui(free, |ui| tick(ui, &mut on, tool.name())).inner.on_hover_text(about);
        if ticked.on_disabled_hover_text(SOLID_IS_ON).changed() {
            tool.switch(fix, on);
        }
        if room.is_some() {
            return on;
        }
        // Its key, unless that is a mouse button with a long name.
        let key = tool.key(settings);
        let short = if matches!(key, Hold::Key(_)) { key.name() } else { "" };
        ui.label(RichText::new(short).weak()).on_hover_text(format!("Or press {} on a logo", key.name()));
        on
    };
    let amount = |ui: &mut Ui, tool: Option<Tool>, on: bool, text: String| {
        let colour = if on || tool.is_some() && wheel == tool { look(ui).accent } else { look(ui).soft };
        // Wide enough for the longest, so that the bar keeps its size.
        ui.allocate_ui_with_layout(vec2(AMOUNT, 28.0), Layout::right_to_left(Align::Center), |ui| {
            ui.set_min_width(AMOUNT);
            ui.add_enabled(on, egui::Label::new(number(text).color(colour)));
        });
    };
    let gap = if room.is_some() { 10.0 } else { 16.0 };
    let width = room.map_or(200.0, |room| (room - 112.0 - AMOUNT - 2.0 * gap).max(50.0));
    // As close together as the rows of the grid.
    ui.spacing_mut().item_spacing.y = 0.0;
    let grid = egui::Grid::new("fix").min_row_height(28.0).spacing(vec2(gap, 0.0)).show(ui, |ui| {
        let depths = [
            (Tool::Clean, "Gives odd pixels on the edge the colour of the edge around them", "How far in from the edge to clean", "How far to clean"),
            (
                Tool::Skip,
                "Takes the colours of the bleed from further in, for when the whole edge has wrong pixels. The logo keeps its size",
                "How many pixels of the edge to skip",
                "How much to skip",
            ),
        ];
        for (tool, about, how, label) in depths {
            let on = tick_for(ui, &mut fix, tool, about);
            let off = tool.switched_off(&fix);
            let (own, usual, most) = match tool {
                Tool::Skip => (&mut fix.skip, DEFAULT_SKIP, MOST_SKIP),
                _ => (&mut fix.clean, DEFAULT_CLEAN, MOST_CLEAN),
            };
            let mut depth = if on { *own } else { off.map_or(usual, |v| v as usize) };
            let slider = Slider::new(&mut depth, 1..=most).show_value(false);
            let slider = ui.add_enabled_ui(on && free, |ui| slide(ui, slider, width)).inner.on_hover_text(how);
            slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, on, label));
            if on {
                *own = depth;
            }
            amount(ui, Some(tool), on && free, format!("{depth} px"));
            ui.end_row();
        }

        let on = tick_for(ui, &mut fix, Tool::Smooth, "Takes the streaks out of the bleed");
        let mut even = fix.even.or(Tool::Smooth.switched_off(&fix)).unwrap_or(DEFAULT_EVEN);
        let slider = Slider::new(&mut even, 0.0..=1.0).show_value(false);
        let slider = ui.add_enabled_ui(on && free, |ui| slide(ui, slider, width)).inner.on_hover_text("Left follows the edge, right is one colour");
        slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, on, "Smoothness"));
        if on {
            fix.even = Some(even);
        }
        let text = if even > 0.995 { "One colour".into() } else { format!("{:.0} %", even * 100.0) };
        amount(ui, Some(Tool::Smooth), on && free, text);
        ui.end_row();
    });
    let wide = grid.response.rect.width();
    let line = Layout::left_to_right(Align::Center);
    ui.allocate_ui_with_layout(vec2(wide, 28.0), line, |ui| {
        let mut on = fix.solid.is_some();
        let about = "Gives the bleed and the edge one colour, instead of the other fixes";
        if tick(ui, &mut on, "Solid colour outline").on_hover_text(about).changed() {
            fix.solid = on.then_some(Solid::USUAL);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(lasso) = lasso {
                let about = "Draw around a part of the logo to give only that part an outline of one colour";
                if editor::lasso_button(ui, *lasso).on_hover_text(format!("Lasso. {about}")).clicked() {
                    *lasso = !*lasso;
                }
                ui.add_space(6.0);
            }
            if let Some(solid) = &mut fix.solid {
                outline_button(ui, solid, outline, pick);
            }
        });
    });
    if let Some(solid) = &mut fix.solid {
        ui.allocate_ui_with_layout(vec2(wide, 28.0), line, |ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.allocate_ui_with_layout(vec2(wide - width - AMOUNT - 2.0 * gap, 28.0), line, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label("Choke");
            });
            let slider = Slider::new(&mut solid.choke, 0..=MOST_CHOKE).show_value(false);
            let slider = slide(ui, slider, width).on_hover_text("How far the colour goes in over the logo, to cover wrong pixels on its edge");
            slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, "Choke"));
            amount(ui, None, true, format!("{} px", solid.choke));
        });
    }
    fix
}

/// Shows the colour of an outline, and opens what is needed to choose another.
fn outline_button(ui: &mut Ui, solid: &mut Solid, outline: Option<[u8; 3]>, pick: &mut bool) {
    /// Until it is known.
    const GREY: [u8; 3] = [128; 3];
    let now = solid.colour.or(outline).unwrap_or(GREY);
    let (mut new, mut automatic, chosen) = (now, false, solid.colour.is_some());
    let button = colour_button_with(ui, vec2(52.0, 22.0), &mut new, "Colour of the outline", |ui| {
        ui.horizontal(|ui| {
            let size = vec2((FIELD.x - ui.spacing().item_spacing.x) / 2.0, 28.0);
            if ui.add_sized(size, Button::new("Pick from logo")).on_hover_text("Click a colour in the picture").clicked() {
                *pick = true;
                ui.close();
            }
            let about = "The colour that most of the edge has";
            automatic = ui.add_enabled(chosen, Button::new("Automatic").min_size(size)).on_hover_text(about).clicked();
        });
    });
    button.on_hover_text(match chosen {
        true => "The colour you chose. Click to change it",
        false => "The colour that most of the edge has. Click to choose another",
    });
    if automatic {
        solid.colour = None;
    } else if new != now {
        solid.colour = Some(new);
    }
}

fn stamp(file: &Path) -> Option<Stamp> {
    let info = std::fs::metadata(file).ok()?;
    Some((info.len(), info.modified().ok()?))
}

/// Memory for an open 70 x 50 cm sheet, with and without bleed together.
const SHEET: u64 = 650_000_000;
/// Memory to leave for opening the next file, and for other programs.
const SPARE: u64 = 1_500_000_000;

/// Use at most a quarter of the computer's memory for open files.
fn files_that_fit() -> usize {
    (memory().ullTotalPhys / 4 / SHEET).max(2) as usize
}

/// How many fit right now next to the other programs, when this many are open.
fn room_now(open: usize) -> usize {
    let memory = memory();
    // Windows can run out of what it may hand out before the memory itself is full.
    let free = memory.ullAvailPhys.min(memory.ullAvailPageFile);
    open.max(1).max(open + (free.saturating_sub(SPARE) / SHEET) as usize)
}

fn memory() -> windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the struct is valid and says how big it is.
    unsafe { GlobalMemoryStatusEx(&mut memory) };
    memory
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{preview::Preview, settings::Hold};
    use egui::{Event as Input, PointerButton, Vec2};

    #[test]
    fn a_fix_comes_back_as_it_was_when_it_is_switched_on_again() {
        let mut fix = Fix { skip: 4, ..Fix::nothing(999) };
        Tool::Skip.switch(&mut fix, false);
        assert_eq!(fix.skip, 0);
        Tool::Skip.switch(&mut fix, true);
        assert_eq!(fix.skip, 4);
    }

    /// Runs one frame of the preview with these mouse events.
    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<Input>) {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)));
        let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
        ctx.run_ui(input, |ui| app.preview(ui)).textures_delta.clear();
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
            found: Vec::new(),
            fixed_by_all: Vec::new(),
            looking_back: Vec::new(), outlines: Vec::new(), lassos: Vec::new(),
            after: Some(After { bleed: DEFAULT_BLEED, fixes: Vec::new(), picture: picture() }),
            area: None,
            mask: None,
            cards: None,
            thumb: None,
            progress: None,
            loaded: true,
            batch: 1,
            used: 0,
            pieces: None,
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
    fn a_box_drawn_with_shift_joins_groups() {
        let ctx = egui::Context::default();
        let mut app = open_app(&ctx);
        let path = PathBuf::from(format!("join-box-{}.pdf", std::process::id()));
        app.items[0].path = path.clone();
        app.selected = Some(path.clone());
        app.settings.saving.apart = true;
        // Three squares in a row.
        let mut art = sheet::Sheet::new(3000, 2000);
        for (i, pixel) in art.pixels.iter_mut().enumerate() {
            let (x, y) = (i % 3000, i / 3000);
            if (950..1050).contains(&y) && [1200..1300, 1450..1550, 1700..1800].iter().any(|span| span.contains(&x)) {
                *pixel = [0, 200, 0, 0, 255];
            }
        }
        app.items[0].logos = Some(Arc::new(Logos::find(&art)));
        app.items[0].after.as_mut().unwrap().picture = Picture::new(Arc::new(Preview::new(art)));
        app.view = View { middle: vec2(1500.0, 1000.0), zoom: Some(1.0) };
        for _ in 0..500 {
            frame(&ctx, &mut app, vec![]);
            let found = app.items[0].pieces.as_ref().is_some_and(|(_, found)| found.lock().unwrap().is_some());
            if found {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        frame(&ctx, &mut app, vec![]);
        let shift = |events: Vec<Input>| std::iter::once(Input::ModifiersChanged(egui::Modifiers::SHIFT)).chain(events).collect();
        let press = |pos, pressed| Input::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::SHIFT };
        // Around the first two, which are left of the middle of the window.
        let centre = ctx.content_rect().center().y;
        let (from, to) = (Pos2::new(60.0, centre - 120.0), Pos2::new(470.0, centre + 120.0));
        let view = app.view;
        frame(&ctx, &mut app, shift(vec![Input::PointerMoved(from)]));
        frame(&ctx, &mut app, shift(vec![press(from, true)]));
        for step in 1..=5 {
            frame(&ctx, &mut app, shift(vec![Input::PointerMoved(from + (to - from) * step as f32 / 5.0)]));
        }
        frame(&ctx, &mut app, shift(vec![press(to, false)]));
        assert_eq!(app.view.middle, view.middle, "the view stays where it is");
        let joins = worker::joins_of(&path);
        worker::set_joins(&path, Vec::new());
        assert_eq!(joins.len(), 1);
        assert_eq!(joins[0].len(), 2);
    }

    #[test]
    fn the_bleed_of_a_clicked_logo_can_be_smoothed() {
        let ctx = egui::Context::default();
        let mut app = open_app(&ctx);
        let mut art = sheet::Sheet::new(3000, 2000);
        for (i, pixel) in art.pixels.iter_mut().enumerate() {
            let (x, y) = (i % 3000, i / 3000);
            if (1400..1600).contains(&x) && (900..1100).contains(&y) {
                *pixel = [0, if x / 9 % 3 == 1 { 250 } else { 60 }, 0, 0, 255];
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
        app.items[0].fixes = vec![Fix { even: Some(0.5), ..Fix::nothing(0) }];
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

        // A key turns something on for the logo under the pointer, and then the
        // wheel moves its slider and no longer zooms.
        let press = |app: &mut App, key| {
            for pressed in [true, false] {
                frame(&ctx, app, vec![Input::Key { key, physical_key: None, pressed, repeat: false, modifiers }]);
            }
        };
        let turn = |app: &mut App, notches: f32, modifiers| {
            let wheel = Input::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, notches),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers,
            };
            frame(&ctx, app, vec![wheel]);
            (0..30).for_each(|_| frame(&ctx, app, vec![]));
        };
        let fix = |app: &App| fix_for(&app.items[0].fixes, 0);
        let zoom = app.view.zoom;
        press(&mut app, egui::Key::C);
        assert_eq!((app.logo, app.wheel, fix(&app).clean), (Some(0), Some(Tool::Clean), DEFAULT_CLEAN));
        turn(&mut app, 1.0, modifiers);
        assert_eq!(fix(&app).clean, DEFAULT_CLEAN + 1);
        // A touchpad can turn less than a notch at a time.
        turn(&mut app, -0.5, modifiers);
        assert_eq!(fix(&app).clean, DEFAULT_CLEAN + 1);
        turn(&mut app, -0.5, modifiers);
        assert_eq!(fix(&app).clean, DEFAULT_CLEAN);
        turn(&mut app, 50.0, modifiers);
        assert_eq!(fix(&app).clean, MOST_CLEAN);
        press(&mut app, egui::Key::E);
        assert_eq!((app.wheel, fix(&app).skip), (Some(Tool::Skip), DEFAULT_SKIP));
        turn(&mut app, 1.0, modifiers);
        assert_eq!(fix(&app).skip, DEFAULT_SKIP + 1);
        turn(&mut app, 50.0, modifiers);
        assert_eq!(fix(&app).skip, MOST_SKIP);
        press(&mut app, egui::Key::E);
        assert_eq!((app.wheel, fix(&app).skip), (None, 0));
        press(&mut app, egui::Key::S);
        assert_eq!((app.wheel, fix(&app).even), (Some(Tool::Smooth), Some(DEFAULT_EVEN)));
        turn(&mut app, 2.0, modifiers);
        assert!((fix(&app).even.unwrap() - 0.6).abs() < 0.001);
        turn(&mut app, -50.0, modifiers);
        assert_eq!((fix(&app).clean, fix(&app).even), (MOST_CLEAN, Some(0.0)));
        assert_eq!(app.view.zoom, zoom);
        turn(&mut app, 1.0, egui::Modifiers { ctrl: true, command: true, ..modifiers });
        assert_eq!(fix(&app).even, Some(0.0));
        assert!(app.view.zoom > zoom);
        // The same key turns it off. The other one is only picked up again.
        press(&mut app, egui::Key::S);
        assert_eq!((app.wheel, fix(&app).even), (None, None));
        press(&mut app, egui::Key::C);
        assert_eq!((app.wheel, fix(&app).clean), (Some(Tool::Clean), MOST_CLEAN));
        // When done, the change stays and the wheel zooms again.
        press(&mut app, egui::Key::Escape);
        let zoom = app.view.zoom;
        turn(&mut app, 1.0, modifiers);
        assert_eq!((app.logo, app.wheel, fix(&app).clean), (None, None, MOST_CLEAN));
        assert!(app.view.zoom > zoom);
        // Away from the logos the key does nothing.
        frame(&ctx, &mut app, vec![Input::PointerMoved(Pos2::new(60.0, 560.0))]);
        press(&mut app, egui::Key::S);
        assert_eq!((app.logo, fix(&app).even), (None, None));
    }

    #[test]
    fn fix_all_fixes_every_bad_logo_and_leaves_an_undone_one_alone() {
        let ctx = egui::Context::default();
        let folder = std::env::temp_dir().join(format!("bleed-maker-fix-all-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let files: Vec<PathBuf> = (0..2).map(|n| folder.join(format!("{n}.png"))).collect();
        for file in &files {
            let image = ::image::RgbaImage::from_fn(700, 500, |x, y| {
                if !(100..600).contains(&x) || !(100..400).contains(&y) {
                    return ::image::Rgba([0; 4]);
                }
                let edge = (x - 100).min(599 - x).min(y - 100).min(399 - y);
                let leftover = (300..330).contains(&x) && y < 102;
                ::image::Rgba(if leftover { [60, 0, 0, 255] } else if edge < 10 { [250, 150, 200, 255] } else { [20, 10, 10, 255] })
            });
            image.save(file).unwrap();
        }
        let run = |auto: AutoFix, undo: bool| {
            let mut app = App::new(&ctx);
            app.settings = Settings::default();
            app.settings.bad.auto = auto;
            app.less_clear = true;
            app.add(files.clone());
            let settle = |app: &mut App| {
                let (start, mut quiet) = (Instant::now(), 0);
                while quiet < 5 {
                    let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1300.0, 1600.0))), ..Default::default() };
                    ctx.run_ui(input, |ui| {
                        app.take_news();
                        app.make_card();
                        app.open_next();
                        app.find_next();
                        app.fix_all(ui.ctx());
                        app.show_bad_bar(ui);
                    }).textures_delta.clear();
                    quiet = if app.opening.is_none() && !app.cutting && app.fixing.is_none() && app.finding.is_none() { quiet + 1 } else { 0 };
                    assert!(start.elapsed().as_secs() < 60);
                }
            };
            settle(&mut app);
            if undo {
                app.start_auto_fix(0, &[0]);
                settle(&mut app);
            }
            let fixed: Vec<bool> = app.items.iter().map(|item| item.is_found(0)).collect();
            let answers: usize = app.items.iter().flat_map(|item| item.cards.iter().flatten()).map(|card| card.answers.len()).sum();
            (fixed, answers)
        };
        assert_eq!(run(AutoFix::All, false), (vec![true, true], 2));
        assert_eq!(run(AutoFix::All, true), (vec![false, true], 2));
        assert_eq!(run(AutoFix::Ahead, false), (vec![false, false], 2));
        assert_eq!(run(AutoFix::Pressed, false), (vec![false, false], 0));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_bar_shows_bad_logos_from_every_file() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx);
        app.settings = Settings::default();
        // Files with a dark block that has a pink line around it, and leftovers.
        let folder = std::env::temp_dir().join(format!("bleed-maker-bar-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let files: Vec<PathBuf> = (0..4).map(|n| folder.join(format!("{n}.png"))).collect();
        for (n, file) in files.iter().enumerate() {
            let image = ::image::RgbaImage::from_fn(700, 500, |x, y| {
                if !(100..600).contains(&x) || !(100..400).contains(&y) {
                    return ::image::Rgba([0; 4]);
                }
                let edge = (x - 100).min(599 - x).min(y - 100).min(399 - y);
                let leftover = n != 1 && (300..330).contains(&x) && y < 102;
                ::image::Rgba(if leftover { [60, 0, 0, 255] } else if edge < 10 { [250, 150, 200, 255] } else { [20, 10, 10, 255] })
            });
            image.save(file).unwrap();
        }
        // These small blocks only have one streak each.
        app.less_clear = true;
        // There is only room for two of them.
        app.room = 2;
        app.add(files.clone());
        let frame_of = |app: &mut App, height: f32, events: Vec<Input>| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1300.0, height)));
            let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
            ctx.run_ui(input, |ui| {
                app.stop_looking_back(ui);
                app.take_news();
                app.make_card();
                app.open_next();
                app.find_next();
                // Only what can be used right away is in the list.
                assert!(app.in_order().all(|(item, _)| item.loaded));
                app.show_bad_bar(ui);
                egui::CentralPanel::default().show(ui, |ui| app.preview(ui));
            }).textures_delta.clear();
        };
        let frame = |app: &mut App, events| frame_of(app, 1600.0, events);
        // Too low for the whole list.
        let low = |app: &mut App, events| frame_of(app, 600.0, events);
        let settle = |app: &mut App| {
            let start = Instant::now();
            let mut quiet = 0;
            while quiet < 5 {
                frame(app, vec![]);
                quiet = if app.opening.is_none() && !app.cutting && app.fixing.is_none() && app.finding.is_none() { quiet + 1 } else { 0 };
                assert!(start.elapsed().as_secs() < 60);
            }
        };
        settle(&mut app);
        let counts: Vec<_> = app.items.iter().map(|item| item.cards.as_ref().unwrap().len()).collect();
        assert_eq!((counts, app.count_cards()), (vec![1, 0, 1, 1], 3));
        let open = |app: &App| app.items.iter().map(|item| item.before.is_some()).collect::<Vec<_>>();
        assert_eq!(open(&app), [true, true, false, false]);

        // A key on a logo of a closed file changes it without opening the file.
        let place = app.items[3].cards.as_ref().unwrap()[0].place();
        frame(&mut app, vec![Input::PointerMoved(place.center())]);
        let key = |key, pressed| Input::Key { key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
        frame(&mut app, vec![key(egui::Key::C, true)]);
        frame(&mut app, vec![key(egui::Key::C, false)]);
        assert_eq!(app.items[3].fixes, [Fix { clean: DEFAULT_CLEAN, ..Fix::nothing(0) }]);
        assert!(app.card.is_some() && app.logo.is_none());
        let streaks = |app: &App, at: usize| app.items[at].cards.as_ref().unwrap()[0].colours_above(315);
        settle(&mut app);
        assert_eq!(open(&app), [true, true, false, false]);
        assert!(streaks(&app, 3) < 20 && streaks(&app, 2) > 150, "{} {}", streaks(&app, 3), streaks(&app, 2));

        // Then the wheel moves the slider. Otherwise it scrolls the list, also over
        // a logo, and only zooms with Ctrl.
        let turn = |app: &mut App, notches: f32, modifiers| {
            let wheel = Input::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, notches),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers,
            };
            low(app, vec![wheel]);
            (0..40).for_each(|_| low(app, vec![]));
        };
        let none = egui::Modifiers::NONE;
        let ctrl = egui::Modifiers { ctrl: true, command: true, ..none };
        let zoom = |app: &App| app.items[0].cards.as_ref().unwrap()[0].view.zoom;
        (0..3).for_each(|_| low(&mut app, vec![]));
        let first = app.items[0].cards.as_ref().unwrap()[0].place();
        low(&mut app, vec![Input::PointerMoved(first.center())]);
        (app.bar_offset, app.card) = (0.0, None);
        turn(&mut app, 1.0, ctrl);
        let zoomed = zoom(&app);
        assert!(zoomed.is_some() && app.bar_offset == 0.0);
        low(&mut app, vec![key(egui::Key::C, true)]);
        low(&mut app, vec![key(egui::Key::C, false)]);
        turn(&mut app, -1.0, none);
        assert_eq!(app.items[0].fixes, [Fix { clean: DEFAULT_CLEAN - 1, ..Fix::nothing(0) }]);
        assert!(app.card.is_some() && app.bar_offset == 0.0);
        low(&mut app, vec![key(egui::Key::Escape, true)]);
        for _ in 0..2 {
            let before = app.bar_offset;
            turn(&mut app, -1.0, none);
            assert!(app.bar_offset > before && zoom(&app) == zoomed);
        }
        assert_eq!(app.items[0].fixes[0].clean, DEFAULT_CLEAN - 1);
        turn(&mut app, 50.0, none);
        assert_eq!((app.bar_offset, zoom(&app)), (0.0, zoomed));
        app.items[0].fixes.clear();
        settle(&mut app);

        // So does the automatic fix, and the same key undoes it.
        let is_auto = |app: &App, at: usize| {
            let Item { fixes, found, .. } = &app.items[at];
            fixes.len() == 1 && found.len() == 1 && found[0].fix == fixes[0]
        };
        let press = |app: &mut App| {
            frame(app, vec![key(egui::Key::A, true)]);
            frame(app, vec![key(egui::Key::A, false)]);
        };
        let place = app.items[2].cards.as_ref().unwrap()[0].place();
        frame(&mut app, vec![Input::PointerMoved(place.center())]);
        // It was found already, so it doesn't take any time.
        press(&mut app);
        assert!(app.fixing.is_none() && is_auto(&app, 2));
        settle(&mut app);
        assert!(streaks(&app, 2) < 20, "{:?}", app.items[2].fixes);
        // Another key shows it as it was before while it is held, without changing anything.
        frame(&mut app, vec![key(egui::Key::B, true)]);
        settle(&mut app);
        assert!(streaks(&app, 2) > 150 && is_auto(&app, 2) && app.items[2].looking_back == [0]);
        frame(&mut app, vec![key(egui::Key::B, false)]);
        frame(&mut app, vec![]);
        assert!(app.looking_back.is_none());
        assert!(streaks(&app, 2) < 20 && is_auto(&app, 2) && app.items[2].looking_back.is_empty());
        press(&mut app);
        settle(&mut app);
        assert!(app.items[2].fixes.is_empty() && streaks(&app, 2) > 150);
        assert_eq!(open(&app), [true, true, false, false]);

        // After a click the wheel zooms that logo, and nothing else. The list stays.
        let click = |app: &mut App, at: Pos2| {
            low(app, vec![Input::PointerMoved(at)]);
            low(app, vec![button(at, PointerButton::Primary, true)]);
            low(app, vec![button(at, PointerButton::Primary, false)]);
        };
        turn(&mut app, 50.0, none);
        let place = app.items[0].cards.as_ref().unwrap()[0].place();
        click(&mut app, place.center());
        assert_eq!((app.focus.as_ref(), app.selected.as_ref()), (Some(&(files[0].clone(), 0)), Some(&files[0])));
        let before = zoom(&app);
        turn(&mut app, 2.0, none);
        assert!(zoom(&app) > before && app.bar_offset == 0.0);
        // Below the picture it scrolls, also when that brings the logo back.
        let zoomed = zoom(&app);
        low(&mut app, vec![Input::PointerMoved(place.center_bottom() + vec2(0.0, 20.0))]);
        turn(&mut app, -1.0, none);
        let down = app.bar_offset;
        assert!(down > 0.0 && zoom(&app) == zoomed);
        turn(&mut app, 1.0, none);
        assert!(app.bar_offset < down && zoom(&app) == zoomed);
        // Escape lets it go, and so does scrolling until it is out of sight.
        low(&mut app, vec![key(egui::Key::Escape, true)]);
        assert!(app.focus.is_none());
        turn(&mut app, 50.0, none);
        let again = app.items[0].cards.as_ref().unwrap()[0].place().center();
        click(&mut app, again);
        assert!(app.focus.is_some());
        low(&mut app, vec![Input::PointerMoved(place.center_bottom() + vec2(0.0, 20.0))]);
        turn(&mut app, -50.0, none);
        assert!(app.focus.is_none() && app.bar_offset > 300.0);
        turn(&mut app, 50.0, none);
        assert!(app.focus.is_none() && app.bar_offset == 0.0);
        (0..3).for_each(|_| frame(&mut app, vec![]));

        // The button in its corner shows it in its own file.
        let place = app.items[3].cards.as_ref().unwrap()[0].place();
        let corner = place.right_top() + vec2(-30.0, 30.0);
        frame(&mut app, vec![Input::PointerMoved(corner)]);
        frame(&mut app, vec![button(corner, PointerButton::Primary, true)]);
        frame(&mut app, vec![button(corner, PointerButton::Primary, false)]);
        assert!(app.focus.is_none() && app.items.iter().all(|item| item.thumb.is_some()));
        assert_eq!((app.selected.as_ref(), app.logo), (Some(&files[3]), Some(0)));
        settle(&mut app);
        assert!(open(&app)[3] && app.items[3].after.as_ref().unwrap().fixes == app.items[3].fixes);

        // On the sheet it works too, instead of what was set by hand.
        let by_hand = vec![Fix { clean: 1, even: Some(0.9), ..Fix::nothing(0) }];
        app.items[3].fixes = by_hand.clone();
        settle(&mut app);
        frame(&mut app, vec![Input::PointerMoved(egui::pos2(400.0, 800.0))]);
        press(&mut app);
        settle(&mut app);
        assert!(is_auto(&app, 3) && app.items[3].fix_before(0) == by_hand[0]);
        let shown = |app: &App| app.items[3].after.as_ref().unwrap().fixes.clone();
        assert_eq!(shown(&app), app.items[3].fixes);
        frame(&mut app, vec![key(egui::Key::B, true)]);
        settle(&mut app);
        // Without any fix, also not the one that was set by hand.
        assert!(shown(&app).is_empty() && is_auto(&app, 3));
        frame(&mut app, vec![key(egui::Key::B, false)]);
        settle(&mut app);
        assert!(shown(&app) == app.items[3].fixes);
        // What is saved is the fixed one.
        assert!(!app.items[3].needs_work(app.wanted) && app.items[3].fixes != by_hand);
        // There is nothing to fix on a good one.
        app.select(files[1].clone());
        settle(&mut app);
        app.start_auto_fix(1, &[0]);
        settle(&mut app);
        assert!(app.items[1].fixes.is_empty() && app.message.is_some(), "{by_hand:?}");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_logo_is_sent_after_a_yes_and_comes_back_in_its_place() {
        use ai_worker::tests::{answer_with, made_up_logo, pretend};
        let folder = std::env::temp_dir().join(format!("bleed-maker-send-part-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("logo.png");
        made_up_logo(&file, (300, 200));
        let back = ::image::RgbaImage::from_pixel(600, 400, ::image::Rgba([20, 30, 210, 255]));
        let google = pretend(vec![(200, answer_with(&back))], Duration::from_millis(20));
        let asked = || google.asked.lock().unwrap().len();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx);
        app.settings = Settings::default();
        app.ai = AiMode::pretend(&ctx, google.server.clone(), &folder);
        app.single.add(vec![file.clone()]);
        let until = |app: &mut App, key: Option<egui::Key>, done: &dyn Fn(&App) -> bool| {
            let start = Instant::now();
            while !done(app) {
                assert!(start.elapsed().as_secs() < 30);
                let press = key.map(|key| Input::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
                let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 800.0)));
                let input = egui::RawInput { screen_rect, events: press.into_iter().collect(), focused: true, ..Default::default() };
                ctx.run_ui(input, |ui| {
                    app.single.work(&app.settings);
                    app.ai.work();
                    app.clean_parts(ui);
                }).textures_delta.clear();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until(&mut app, None, &|app| app.single.cut_for_ai(&file, None).is_ok());
        // It is cut out next to the window, and shown as being cleaned up from the start.
        app.single.ai_wish = Some((file.clone(), None));
        until(&mut app, None, &|app| app.single.ai_wish.is_none());
        assert_eq!(app.single.cleaning, [(file.clone(), None)]);
        assert_eq!(app.single.cleaning_progress[0].2, "Getting it ready to send");
        until(&mut app, None, &|app| app.part_asking.is_some());
        // Escape is a no: nothing is sent, and it can be asked for again.
        until(&mut app, Some(egui::Key::Escape), &|app| app.part_asking.is_none());
        assert!(app.single.cleaning.is_empty() && app.part_cutting.is_empty() && app.part_jobs.is_empty());
        app.single.ai_wish = Some((file.clone(), None));
        until(&mut app, None, &|app| app.part_asking.is_some());
        assert_eq!(asked(), 0);
        let (job, size) = app.part_asking.take().unwrap();
        app.send_part(job, size);
        until(&mut app, None, &|app| app.single.cleaning.is_empty());
        assert!(asked() == 1 && app.part_cutting.is_empty() && app.part_jobs.is_empty());
        let new = app.single.selected().unwrap();
        assert!(new != file && parts::file_name(new).contains("AI"), "{new:?}");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn pages_from_a_mail_come_in_without_background_and_are_shown() {
        let blocks = "1 0 0 0 k\n10 10 30 30 re\nf\n0 0 1 0 k\n80 10 40 40 re\nf\n";
        let file = pieces::tests::pdf("mail-pages", &[pieces::tests::PAGE, blocks]);
        let ctx = egui::Context::default();
        let mut made = Vec::new();
        // From a mail with backgrounds taken away and with them kept, and not from a mail.
        for (from_mail, mut away, gone) in [(true, true, true), (true, false, false), (false, true, false)] {
            let mut app = App::new(&ctx);
            app.settings = Settings { mail_no_background: away, ..Settings::default() };
            let marked = PathBuf::from("sheet with marks.pdf");
            edit::found_marks(&marked, true);
            app.add(vec![marked.clone()]);
            assert_eq!(app.mode, Mode::Bleed);
            app.pages.look_into(vec![file.clone()], pages::To { mode: Mode::Single, sizes: Vec::new(), from_mail });
            let start = Instant::now();
            while app.single.is_empty() {
                assert!(start.elapsed().as_secs() < 30);
                app.take_pages(&ctx);
                let key = Input::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
                let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 800.0)));
                let input = egui::RawInput { screen_rect, events: vec![key], focused: true, ..Default::default() };
                ctx.run_ui(input, |ui| app.pages.show(ui, app.settings.backdrop, &mut away)).textures_delta.clear();
                std::thread::sleep(Duration::from_millis(5));
            }
            // The side with marks was open, and the first new one is on the screen.
            assert_eq!((app.mode, app.single.len()), (Mode::Single, 2));
            let first = app.single.selected().unwrap().to_owned();
            assert_eq!(edit::is_without_background(&first), gone, "{from_mail} {away}");
            made.push(first.with_file_name(parts::file_name(&first).replace("page 1", "page 2")));
            assert!(!edit::is_without_background(made.last().unwrap()));
            made.push(first);
        }
        made.iter().chain([&file]).for_each(|file| _ = std::fs::remove_file(file));
    }

    #[test]
    fn small_sheets_in_a_zip_file_come_in_as_large_ones() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-zip-sheets-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let names = ["zip b.ai", "zip a.ai", "zip c.ai"];
        let sheets = names.map(|name| std::fs::read(large::tests::small_sheet(name, 15, true)).unwrap());
        let inside: Vec<(&[u8], &[u8], bool, u16)> = names.iter().zip(&sheets).map(|(name, sheet)| (name.as_bytes(), &sheet[..], true, 0)).collect();
        let zip = folder.join("wetransfer_made-up.zip");
        std::fs::write(&zip, zip::tests::zipped(&inside)).unwrap();
        let text = "https://we.tl/t-abc\n24122026 - Skolen\nzip a\u{200B}.ai".to_owned();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx);
        app.settings = Settings::default();
        transfer::remember(&mail::Mail { text, ..Default::default() });
        app.drop_files(vec![zip.clone()]);
        let until = |app: &mut App, press: bool, done: &dyn Fn(&App) -> bool| {
            let start = Instant::now();
            while !done(app) {
                assert!(start.elapsed().as_secs() < 30);
                app.take_pages(&ctx);
                let key = Input::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
                let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0)));
                let events = if press { vec![key] } else { Vec::new() };
                let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
                ctx.run_ui(input, |ui| app.pages.show(ui, app.settings.backdrop, &mut false)).textures_delta.clear();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until(&mut app, false, &|app| app.pages.is_asking());
        assert!(app.items.is_empty() && app.single.is_empty());
        until(&mut app, true, &|app| !app.items.is_empty());
        // Next to the zip file, with the date of the mail, and in the list with marks.
        let made = ["24122026 - Ark 1 - 15 stk.pdf", "24122026 - Ark 2 - 8 stk.pdf"].map(|name| folder.join(name));
        assert_eq!(app.items.iter().map(|item| item.path.clone()).collect::<Vec<_>>(), made);
        assert!(made.iter().all(|file| file.exists()) && !app.pages.is_asking());
        // A folder that no mail tells of works too, with the date of today.
        let loose = folder.join("loose");
        std::fs::create_dir_all(&loose).unwrap();
        ["loose a.ai", "loose b.ai"].iter().zip(&sheets).for_each(|(name, sheet)| std::fs::write(loose.join(name), sheet).unwrap());
        app.drop_files(incoming::in_folder(loose.clone()));
        until(&mut app, false, &|app| app.pages.is_asking());
        until(&mut app, true, &|app| app.items.len() == 3);
        let made = loose.join(format!("{} - Ark 1 - 15 stk.pdf", transfer::today()));
        assert!(made.exists() && app.items.iter().any(|item| item.path == made));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn files_without_alignment_marks_go_to_the_other_list() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx);
        let folder = std::env::temp_dir().join(format!("bleed-maker-sort-{}", std::process::id()));
        let [picture, marked, unmarked, kept, unknown] =
            ["logo.png", "sheet.pdf", "one logo.pdf", "kept.pdf", "not open yet.pdf"].map(|name| folder.join(name));
        edit::found_marks(&marked, true);
        edit::found_marks(&unmarked, false);
        edit::found_marks(&kept, false);
        app.by_hand.push(kept.clone());
        app.add(vec![picture.clone(), marked.clone(), unmarked.clone(), kept.clone(), unknown.clone()]);
        app.select(picture.clone());
        app.sort_out();
        let left: Vec<&Path> = app.items.iter().map(|item| item.path.as_path()).collect();
        assert_eq!(left, [&*marked, &*kept, &*unknown]);
        assert!(app.single.has(&picture) && app.single.has(&unmarked));
        // The one on the screen is shown on its new side.
        assert_eq!((app.mode, app.single.selected()), (Mode::Single, Some(picture.as_path())));
        // Once it is known, the last one moves too, without taking the screen.
        edit::found_marks(&unknown, false);
        app.sort_out();
        assert_eq!((app.items.len(), app.mode, app.single.selected()), (2, Mode::Single, Some(picture.as_path())));
        // A file moved back by hand stays.
        app.move_to_mode((vec![unmarked.clone()], Mode::Bleed));
        app.sort_out();
        assert!(app.items.iter().any(|item| item.path == unmarked));
        assert_eq!(app.mode, Mode::Bleed);
    }

    #[test]
    fn the_bar_has_new_files_first_and_the_same_logos_together() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx);
        app.settings = Settings::default();
        (app.less_clear, app.room) = (true, 1);
        let folder = std::env::temp_dir().join(format!("bleed-maker-same-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        // Three times the same block, and one that is larger.
        let files: Vec<PathBuf> = (0..4).map(|n| folder.join(format!("{n}.png"))).collect();
        let blocks = [(100, 200), (500, 200), (900, 200), (1300, 260)];
        for file in &files {
            let image = ::image::RgbaImage::from_fn(1700, 400, |x, y| {
                let block = blocks.iter().find(|(left, size)| (*left..left + size).contains(&x) && (100..100 + size).contains(&y));
                let Some((left, size)) = block else { return ::image::Rgba([0; 4]) };
                let (x, y) = (x - left, y - 100);
                let edge = x.min(size - 1 - x).min(y).min(size - 1 - y);
                let leftover = (80..110).contains(&x) && y < 2;
                ::image::Rgba(if leftover { [60, 0, 0, 255] } else if edge < 10 { [250, 150, 200, 255] } else { [20, 10, 10, 255] })
            });
            image.save(file).unwrap();
        }
        let frame = |app: &mut App, events: Vec<Input>| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1300.0, 700.0)));
            let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
            ctx.run_ui(input, |ui| {
                app.take_news();
                app.make_card();
                app.open_next();
                app.find_next();
                app.show_bad_bar(ui);
                egui::CentralPanel::default().show(ui, |ui| app.preview(ui));
            }).textures_delta.clear();
        };
        let settle = |app: &mut App| {
            let (start, mut quiet) = (Instant::now(), 0);
            while quiet < 5 {
                frame(app, vec![]);
                let busy = app.opening.is_some() || app.cutting || app.fixing.is_some() || app.finding.is_some();
                quiet = if busy { 0 } else { quiet + 1 };
                assert!(start.elapsed().as_secs() < 60);
            }
        };
        app.add(files[..2].to_vec());
        settle(&mut app);
        // They can be opened again as RGB, also while something is being made.
        app.settings.saving.keep_rgb = true;
        app.open_again(&ctx);
        (0..3).for_each(|_| frame(&mut app, vec![]));
        app.open_again(&ctx);
        settle(&mut app);
        assert!(app.items[0].before.as_ref().unwrap().preview().sheet().rgb && app.items[1].loaded);
        let cards = app.items[0].cards.as_ref().unwrap();
        let together: Vec<usize> = cards.iter().map(|card| card.suspects.len()).collect();
        assert_eq!((together, app.count_cards()), (vec![3, 1], 8));
        // The closed one is done too.
        assert!(app.items.iter().all(|item| item.loaded && item.progress.is_none()) && app.items[1].before.is_none());

        // What is done to one of them is done to all.
        let place = app.items[0].cards.as_ref().unwrap()[0].place();
        frame(&mut app, vec![Input::PointerMoved(place.center())]);
        let key = |key, pressed| Input::Key { key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
        for what in [egui::Key::A, egui::Key::B, egui::Key::A] {
            frame(&mut app, vec![key(what, true)]);
            frame(&mut app, vec![key(what, false)]);
            settle(&mut app);
            let item = &app.items[0];
            let counts = (item.fixes.len(), item.found.len(), item.looking_back.len());
            assert_eq!(counts, match what { egui::Key::B => (3, 3, 3), _ if item.fixes.is_empty() => (0, 0, 0), _ => (3, 3, 0) });
        }
        assert!(app.items[0].fixes.is_empty());

        // New files come first, and the list goes there.
        (app.move_to, app.anchor) = (Some(300.0), None);
        settle(&mut app);
        assert_eq!(app.bar_offset, 300.0);
        app.add(files[2..].to_vec());
        assert_eq!(app.selected.as_ref(), Some(&files[2]));
        settle(&mut app);
        let order: Vec<usize> = app.order().iter().map(|(at, _)| *at).collect();
        assert_eq!((order, app.bar_offset), (vec![2, 2, 3, 3, 0, 0, 1, 1], 0.0));
        // Their pictures stay, also far out of view.
        assert!(app.in_order().all(|(_, card)| !card.pictures.is_empty()));

        // What is in view stays there when something is added above it.
        (app.items[2].loaded, app.opening) = (false, Some(files[2].clone()));
        (app.move_to, app.anchor) = (Some(900.0), None);
        (0..5).for_each(|_| frame(&mut app, vec![]));
        let anchor = app.anchor.clone().unwrap();
        let top = |app: &App| {
            let item = app.items.iter().find(|item| item.path == anchor.0).unwrap();
            item.cards.as_ref().unwrap().iter().find(|card| card.id() == anchor.1).unwrap().place().top()
        };
        let (before, offset) = (top(&app), app.bar_offset);
        (app.items[2].loaded, app.opening) = (true, None);
        settle(&mut app);
        let moved = [before, top(&app), offset, app.bar_offset];
        assert!((moved[1] - moved[0]).abs() < 1.0 && moved[3] > moved[2] + 100.0, "{anchor:?} {moved:?}");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_sliders_stay_in_view_with_a_part_of_the_logo() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx);
        app.settings = Settings::default();
        app.less_clear = true;
        let file = std::env::temp_dir().join(format!("bleed-maker-stay-{}.png", std::process::id()));
        let image = ::image::RgbaImage::from_fn(700, 700, |x, y| {
            let edge = x.min(699 - x).min(y).min(699 - y);
            let leftover = (300..330).contains(&x) && (100..102).contains(&y);
            ::image::Rgba(match edge {
                0..100 => [0; 4],
                _ if leftover => [60, 0, 0, 255],
                100..110 => [250, 150, 200, 255],
                _ => [20, 10, 10, 255],
            })
        });
        image.save(&file).unwrap();
        let frame = |app: &mut App, height: f32, events: Vec<Input>| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1300.0, height)));
            let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
            ctx.run_ui(input, |ui| {
                app.take_news();
                app.make_card();
                app.open_next();
                app.show_bad_bar(ui);
            }).textures_delta.clear();
        };
        app.add(vec![file.clone()]);
        let start = Instant::now();
        while app.opening.is_some() || app.cutting || app.count_cards() == 0 {
            frame(&mut app, 900.0, vec![]);
            assert!(start.elapsed().as_secs() < 60);
        }
        (0..5).for_each(|_| frame(&mut app, 900.0, vec![]));
        let place = app.items[0].cards.as_ref().unwrap()[0].place();
        // So low that the picture's last part is out of view: the sliders are at the bottom.
        let low = place.bottom() - 40.0;
        let click = |app: &mut App, at: Pos2| {
            (0..3).for_each(|_| frame(app, low, vec![]));
            frame(app, low, vec![Input::PointerMoved(at)]);
            frame(app, low, vec![button(at, PointerButton::Primary, true)]);
            frame(app, low, vec![button(at, PointerButton::Primary, false)]);
        };
        // A click there isn't one on the picture, unless it is switched off.
        let there = egui::pos2(place.center().x, low - 3.0);
        click(&mut app, there);
        assert!(app.focus.is_none());
        app.settings.bad.follow = false;
        click(&mut app, there);
        assert!(app.focus.is_some());
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn one_file_can_be_saved_and_then_taken_off() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx);
        app.settings = Settings::default();
        let folder = std::env::temp_dir().join(format!("bleed-maker-one-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let files: Vec<PathBuf> = (0..3).map(|n| folder.join(format!("{n}.png"))).collect();
        let block = |x: u32, y: u32| ::image::Rgba(if (20..80).contains(&x.max(y)) && x.min(y) > 20 { [9, 9, 9, 255] } else { [0; 4] });
        files.iter().for_each(|file| ::image::RgbaImage::from_fn(100, 100, block).save(file).unwrap());
        app.add(files.clone());
        app.save(|item| item.path == files[1]);
        let start = Instant::now();
        while app.saving {
            app.take_news();
            assert!(start.elapsed().as_secs() < 60);
        }
        let saved = |item: &Item| matches!(&item.status, Status::Saved(made) if made.iter().all(|file| file.exists()));
        assert_eq!(app.items.iter().map(saved).collect::<Vec<_>>(), [false, true, false]);
        assert!(app.selected.as_ref() == Some(&files[0]) && app.items[0].status.can_save());
        // The one on screen stays there, unless it is taken off itself.
        app.take_off(saved);
        assert_eq!((app.items.len(), app.selected.as_ref()), (2, Some(&files[0])));
        app.take_off(|item| item.path == files[0]);
        assert_eq!((app.items.len(), app.selected.as_ref()), (1, Some(&files[2])));

        // Saved files are closed by themselves if that is wanted, and only those.
        app.add(files[..2].to_vec());
        let missing = folder.join("missing.png");
        app.add(vec![missing.clone()]);
        for close in [false, true] {
            app.settings.saving.bleed.close = close;
            app.save(|item| item.path != files[2]);
            let before = app.all_saving();
            assert_eq!(before, [true, false, false]);
            app.close_saved(before);
            assert_eq!(app.items.len(), 4);
            while app.saving {
                app.take_news();
                assert!(start.elapsed().as_secs() < 60);
            }
            app.close_saved(before);
            assert_eq!(app.items.len(), if close { 2 } else { 4 });
        }
        assert!(app.items.iter().all(|item| item.path == files[2] || item.path == missing));
        assert!(app.closed.as_ref().unwrap().exists() && app.message.is_some() && app.current().is_some());
        std::fs::remove_dir_all(&folder).unwrap();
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
