//! Does the slow work away from the window, one file at a time.

use std::{
    borrow::Cow,
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
};

use rayon::prelude::*;

use crate::{
    auto::auto_fix,
    bleed::{Fix, Packed, Patch, add_bleed, change_bleed, cut, find_bad, lift_marks, outline_colour, paint_marks},
    image_file,
    judge::Bad,
    lasso::{self, InPixels},
    logos::Logos,
    preview::Preview,
    read::read_sheet,
    settings::{LineUp, Output, Saving, WIDEST},
    sheet::{DPI, Sheet},
    single::{cut as cut_sheet, visible_area},
    thumb::Thumb,
    trace::{Shape, trace, trace_mask},
    twins::twins,
    vector::{bounds, shifted},
    write::{self, Art},
};

/// The outline of the artwork as a path.
pub type Mask = Arc<Vec<Shape>>;

/// The artwork as it was opened.
#[derive(Clone)]
pub struct Original {
    pub preview: Arc<Preview>,
    pub logos: Arc<Logos>,
}

/// A logo with bad bleed, and what it takes to make that bleed again.
pub struct Suspect {
    pub bad: Bad,
    /// The first logo with bad bleed on this sheet that looks the same. Often that is
    /// this one.
    pub twin: usize,
    original: Packed,
    pub logos: Arc<Logos>,
}

/// How to show one logo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    /// With bleed, and this done to it.
    Bleed(Fix),
    /// As it is in the artwork, without bleed.
    Original(usize),
}

impl Side {
    pub fn logo(self) -> usize {
        match self {
            Self::Bleed(Fix { logo, .. }) | Self::Original(logo) => logo,
        }
    }
}

/// One logo, with nothing around it.
pub struct CutOut {
    /// Where on the sheet it starts, and its width and height there.
    pub corner: [usize; 2],
    pub size: [usize; 2],
    pub small: Thumb,
    /// With every pixel, if that was asked for.
    pub whole: Option<Arc<Preview>>,
}

pub enum Command {
    /// Get a file ready to look at, with this much bleed in millimetres. The
    /// original and its mask are passed along if it has been opened before.
    /// Also looks for logos with bad bleed, if that isn't known yet.
    Prepare { file: PathBuf, bleed: f32, fixes: Vec<Fix>, lassos: Vec<InPixels>, before: Option<Original>, mask: Option<Mask>, look: bool, keep_rgb: bool },
    /// Make the edge and bleed of one logo again.
    Change { file: PathBuf, bleed: f32, before: Original, fix: Fix, lassos: Vec<InPixels> },
    /// Only look for logos with bad bleed, without keeping the file open.
    Look { file: PathBuf, keep_rgb: bool },
    Save { files: Vec<ToSave>, bleed: f32, saving: Saving },
}

/// What to do with one logo.
pub enum ForLogo {
    /// Make it by itself, if its bleed is bad. Either every pixel of it or only a
    /// small picture.
    CutOut { file: PathBuf, bleed: f32, suspect: Arc<Suspect>, side: Side, whole: bool, lassos: Vec<InPixels> },
    /// Find the settings that make its bleed better.
    AutoFix { file: PathBuf, bleed: f32, logo: usize, from: Artwork },
    /// Find the colour that most of its edge has.
    Outline { file: PathBuf, logo: usize, from: Artwork },
}

/// Where to get the artwork of a logo from.
pub enum Artwork {
    Open(Original),
    Packed(Arc<Suspect>),
}

/// A file to save, with whatever is already worked out for it.
pub struct ToSave {
    pub file: PathBuf,
    /// The bleed and settings of its own, for a file with alignment marks.
    pub own: Option<(f32, Box<Saving>)>,
    pub fixes: Vec<Fix>,
    pub lassos: Vec<InPixels>,
    pub before: Option<Original>,
    pub after: Option<Arc<Preview>>,
    pub mask: Option<Mask>,
}

pub enum Event {
    /// With the logos that look bad, if that was looked into.
    Before(PathBuf, Original, Option<Vec<Suspect>>),
    Looked(PathBuf, Vec<Suspect>, Thumb),
    /// Nothing if it couldn't be made.
    CutOut { file: PathBuf, bleed: f32, side: Side, cut_out: Option<CutOut> },
    /// Nothing if the logo has no streaks.
    AutoFix { file: PathBuf, bleed: f32, logo: usize, fix: Option<Fix> },
    /// Red, green and blue on screen.
    Outline { file: PathBuf, logo: usize, colour: [u8; 3] },
    /// With the part of the sheet that isn't empty.
    After(PathBuf, f32, Vec<Fix>, Arc<Preview>, Option<[usize; 4]>),
    Changed { file: PathBuf, bleed: f32, fix: Fix, patch: Patch },
    Mask(PathBuf, Mask),
    Unreadable(PathBuf, String),
    Saving(PathBuf),
    Saved(PathBuf, Vec<PathBuf>),
    NotSaved(PathBuf, String),
    SavingDone,
}

// Memory that was let go is kept by the allocator otherwise, and on a PC with little memory
// other programs and the next file need it.

/// Whether a large picture was let go since memory was last handed back.
static LET_GO: AtomicBool = AtomicBool::new(false);
/// Whether that is being done now.
static HANDING_BACK: AtomicBool = AtomicBool::new(false);

/// Tells that a large picture was let go.
pub fn let_go() {
    LET_GO.store(true, Ordering::Relaxed);
}

/// Hands memory back next to the window once a large picture was let go. The parallel
/// threads hold most of it, and asking them takes a moment, so the window doesn't wait.
pub fn hand_back_if_let_go() {
    if HANDING_BACK.load(Ordering::Relaxed) || !LET_GO.swap(false, Ordering::Relaxed) {
        return;
    }
    HANDING_BACK.store(true, Ordering::Relaxed);
    thread::spawn(|| {
        // SAFETY: only asks the allocator to hand back what it doesn't use.
        rayon::broadcast(|_| unsafe { libmimalloc_sys::mi_collect(true) });
        HANDING_BACK.store(false, Ordering::Relaxed);
    });
    // What this thread let go itself, which is little and quick.
    unsafe { libmimalloc_sys::mi_collect(false) };
}

/// The places to hand out work: for whole files, for the pictures of single logos, and
/// for finding their settings. And where the news comes in.
pub type Workers = (Sender<Command>, [Sender<ForLogo>; 2], Receiver<Event>);

pub fn start(wake: impl Fn() + Clone + Send + 'static) -> Workers {
    let (commands, todo) = channel();
    let (news, events) = channel();
    let logos = [(); 2].map(|()| start_logos(news.clone(), wake.clone()));
    thread::spawn(move || {
        let tell = |event| {
            let _ = news.send(event);
            wake();
        };
        let mut made = Made::new();
        for command in todo {
            match command {
                Command::Prepare { file, bleed, fixes, lassos, before, mask, look, keep_rgb } => {
                    let opened = match before {
                        Some(before) => Ok((before, None)),
                        None => unless_it_breaks(|| open(&file, look, keep_rgb)),
                    };
                    let (before, bad) = match opened {
                        Ok(opened) => opened,
                        Err(why) => {
                            tell(Event::Unreadable(file, why));
                            continue;
                        }
                    };
                    tell(Event::Before(file.clone(), before.clone(), bad));
                    let made = unless_it_breaks(|| {
                        if mask.is_none() {
                            tell(Event::Mask(file.clone(), Arc::new(trace_mask(before.preview.sheet()))));
                        }
                        Ok(Preview::new(with_bleed(&before, bleed, &fixes, &lassos)))
                    });
                    tell(match made {
                        Ok(after) => {
                            let area = visible_area(after.sheet());
                            Event::After(file, bleed, fixes, Arc::new(after), area)
                        }
                        Err(why) => Event::Unreadable(file, why),
                    });
                }
                Command::Change { file, bleed, before, fix, lassos } => {
                    let mut patch = change_bleed(before.preview.sheet(), [0, 0], pixels(bleed), &before.logos, fix);
                    lasso::paint_patch(&mut patch, before.preview.sheet(), [0, 0], pixels(bleed), &lassos);
                    tell(Event::Changed { file, bleed, fix, patch });
                }
                Command::Look { file, keep_rgb } => match unless_it_breaks(|| look(&file, keep_rgb)) {
                    Ok((suspects, thumb)) => tell(Event::Looked(file, suspects, thumb)),
                    Err(why) => tell(Event::Unreadable(file, why)),
                },
                Command::Save { files, bleed, saving } => {
                    for mut todo in files {
                        let file = todo.file.clone();
                        tell(Event::Saving(file.clone()));
                        let (bleed, saving) = match todo.own.take() {
                            Some((bleed, own)) => (bleed, *own),
                            None => (bleed, saving.clone()),
                        };
                        match unless_it_breaks(|| save(todo, bleed, &saving, &mut made)) {
                            Ok(made) => tell(Event::Saved(file, made)),
                            Err(why) => tell(Event::NotSaved(file, why)),
                        }
                    }
                    tell(Event::SavingDone);
                }
            }
        }
    });
    (commands, logos, events)
}

/// One file that something is wrong with must not keep all the others waiting forever.
pub fn unless_it_breaks<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| Err("Something went wrong with this file".into()))
}

/// Does the work for single logos next to everything else, so that their sliders
/// don't have to wait for a file that is being opened.
fn start_logos(news: Sender<Event>, wake: impl Fn() + Send + 'static) -> Sender<ForLogo> {
    let (logos, todo) = channel::<ForLogo>();
    thread::spawn(move || {
        let mut last = None;
        for logo in todo {
            let news_of_it = match logo {
                ForLogo::CutOut { file, bleed, suspect, side, whole, lassos } => {
                    let made = unless_it_breaks(|| {
                        let Unpacked { suspect, corner, original } = unpack(&mut last, suspect);
                        Ok(cut_out(suspect, *corner, original, bleed, side, whole, &lassos))
                    });
                    Event::CutOut { file, bleed, side, cut_out: made.ok() }
                }
                ForLogo::AutoFix { file, bleed, logo, from } => {
                    let found = unless_it_breaks(|| Ok(match from {
                        Artwork::Open(Original { preview, logos }) => {
                            auto_fix(preview.sheet(), [0, 0], pixels(bleed), &logos, logo)
                        }
                        Artwork::Packed(suspect) => {
                            let Unpacked { suspect, corner, original } = unpack(&mut last, suspect);
                            auto_fix(original, *corner, pixels(bleed), &suspect.logos, logo)
                        }
                    }));
                    Event::AutoFix { file, bleed, logo, fix: found.unwrap_or(None) }
                }
                ForLogo::Outline { file, logo, from } => {
                    let found = unless_it_breaks(|| Ok(match from {
                        Artwork::Open(Original { preview, logos }) => outline_colour(preview.sheet(), [0, 0], &logos, logo),
                        Artwork::Packed(suspect) => {
                            let Unpacked { suspect, corner, original } = unpack(&mut last, suspect);
                            outline_colour(original, *corner, &suspect.logos, logo)
                        }
                    }));
                    Event::Outline { file, logo, colour: found.unwrap_or_default() }
                }
            };
            let _ = news.send(news_of_it);
            wake();
        }
    });
    logos
}

struct Unpacked {
    suspect: Arc<Suspect>,
    corner: [usize; 2],
    original: Sheet,
}

/// Keeps the last one, as its slider may still be moving.
fn unpack(last: &mut Option<Unpacked>, suspect: Arc<Suspect>) -> &Unpacked {
    // Any other one goes first, to make room.
    last.take_if(|last| !Arc::ptr_eq(&last.suspect, &suspect));
    last.get_or_insert_with(|| {
        let (corner, original) = suspect.original.open();
        Unpacked { suspect, corner, original }
    })
}

/// Empty pixels around a logo that is cut out.
const AROUND: usize = 12;

/// Bad spots with fewer pixels of streaks than this can hardly be seen.
const TOO_SMALL: f32 = 12.0;

fn open(file: &Path, look: bool, keep_rgb: bool) -> Result<(Original, Option<Vec<Suspect>>), String> {
    let mut sheet = load(file, keep_rgb)?;
    let logos = Arc::new(Logos::find(&sheet));
    let suspects = look.then(|| suspects(&sheet, &logos));
    paint_marks(&mut sheet);
    Ok((Original { preview: Arc::new(Preview::new(sheet)), logos }, suspects))
}

fn look(file: &Path, keep_rgb: bool) -> Result<(Vec<Suspect>, Thumb), String> {
    let sheet = load(file, keep_rgb)?;
    Ok((suspects(&sheet, &Arc::new(Logos::find(&sheet))), Thumb::of_sheet(&sheet)))
}

/// The logos with bad bleed on a sheet without marks.
pub fn suspects_of(sheet: &Sheet, logos: &Arc<Logos>) -> Vec<Suspect> {
    suspects(sheet, logos)
}

fn suspects(sheet: &Sheet, logos: &Arc<Logos>) -> Vec<Suspect> {
    let bad: Vec<Bad> = find_bad(sheet, logos).into_iter().filter(|bad| bad.score >= TOO_SMALL).collect();
    let twins = twins(sheet, logos, &bad.iter().map(|bad| bad.logo).collect::<Vec<_>>());
    let pack = |(bad, twin): (Bad, usize)| {
        Suspect { original: Packed::new(sheet, bad.area, pixels(WIDEST)), bad, twin, logos: logos.clone() }
    };
    bad.into_par_iter().zip(twins).map(pack).collect()
}

fn cut_out(suspect: &Suspect, corner: [usize; 2], original: &Sheet, bleed: f32, side: Side, whole: bool, lassos: &[InPixels]) -> CutOut {
    let room = pixels(bleed).ceil() as usize + AROUND;
    let area @ [left, top, right, bottom] = suspect.bad.area;
    let (corner, sheet) = match side {
        Side::Bleed(fix) => {
            let mut patch = change_bleed(original, corner, pixels(bleed), &suspect.logos, fix);
            lasso::paint_patch(&mut patch, original, corner, pixels(bleed), lassos);
            patch.cut_out([left.saturating_sub(room), top.saturating_sub(room), right + room, bottom + room])
        }
        // The same part of the sheet.
        Side::Original(logo) => {
            let (corner, mut sheet) = cut(original, corner, area, room);
            let wide = sheet.width;
            sheet.pixels.par_chunks_mut(wide).enumerate().for_each(|(y, row)| {
                for (x, pixel) in row.iter_mut().enumerate() {
                    if suspect.logos.of(x + corner[0], y + corner[1]) != Some(logo) {
                        *pixel = [0; 5];
                    }
                }
            });
            (corner, sheet)
        }
    };
    let (size, small) = ([sheet.width, sheet.height], Thumb::of_logo(&sheet));
    CutOut { corner, size, small, whole: whole.then(|| Arc::new(Preview::new(sheet))) }
}

fn with_bleed(before: &Original, bleed: f32, fixes: &[Fix], lassos: &[InPixels]) -> Sheet {
    let mut sheet = before.preview.sheet().clone();
    lift_marks(&mut sheet);
    add_bleed(&mut sheet, pixels(bleed), &before.logos, fixes);
    lasso::paint(&mut sheet, before.preview.sheet(), pixels(bleed), lassos);
    sheet
}

pub fn pixels(mm: f32) -> f32 {
    mm / 25.4 * DPI as f32
}

pub fn load(file: &Path, keep_rgb: bool) -> Result<Sheet, String> {
    if is_ours(file) {
        return Err("This file was made by this app. Use the original artwork instead".into());
    }
    let mut sheet = if image_file::is_image(file) { image_file::open(file)?.to_sheet(keep_rgb) } else { read_sheet(file, keep_rgb)? };
    crate::edit::keep_apart(&mut sheet, &crate::edit::of(file));
    Ok(sheet)
}

/// The files made since the app was opened, and which artwork each belongs to.
pub type Made = HashMap<PathBuf, PathBuf>;

/// Makes the wanted files, using what is already worked out.
fn save(todo: ToSave, bleed: f32, saving: &Saving, made: &mut Made) -> Result<Vec<PathBuf>, String> {
    let ToSave { file, fixes, lassos, before, after, mask, .. } = todo;
    let output = saving.bleed;
    // The mask alone needs to know how large the sheet is, and what is on it.
    let missing = output.original || output.mask && mask.is_none() || !output.bleed || after.is_none();
    let before = match before {
        None if missing => Some(open(&file, false, saving.keep_rgb)?.0),
        before => before,
    };
    let opened = || before.as_ref().expect("opened when something is missing");
    let after = match after {
        None if output.bleed => Some(Arc::new(Preview::new(with_bleed(opened(), bleed, &fixes, &lassos)))),
        after => after,
    };
    let sheet = after.as_ref().filter(|_| output.bleed).unwrap_or_else(|| &opened().preview).sheet();
    let has_marks = !sheet.marks.is_empty();
    let mask = output.mask.then(|| mask.unwrap_or_else(|| Arc::new(trace_mask(opened().preview.sheet()))));
    let size = (sheet.width, sheet.height);
    let line_up = if has_marks || !saving.line_up.only_marked { saving.line_up } else { LineUp::NOTHING };
    let mut parts = Parts {
        original: output.original.then(|| Cow::Borrowed(opened().preview.sheet())),
        art: output.bleed.then_some(Art::Picture(sheet)),
        mask: mask.as_ref().map(|mask| (Cow::Borrowed(&mask[..]), size)),
        line_up,
        keep: None,
    };
    // Each logo in a group or a file of its own, without the marks of the sheet.
    let pieces = if saving.apart { join_pieces(pieces_of(sheet), &joins_of(&file)) } else { Vec::new() };
    if saving.keep_vector && output.bleed {
        let art = crate::keep::artwork(&file).map(Arc::new);
        let mask = art.as_ref().filter(|_| output.mask).and_then(|_| crate::keep::mask(&file)).map(Arc::new);
        if art.is_some() {
            let logos = if pieces.is_empty() { pieces_of(sheet) } else { pieces.iter().flat_map(|piece| piece.parts.clone()).collect() };
            parts.keep = Some(Keep { art, mask, pieces: logos, area: [0, 0, size.0, size.1], place: write::OWN_PLACE });
        }
    }
    if pieces.len() > 1 && saving.apart_files {
        let original = output.original.then(|| opened().preview.sheet());
        let mut new = Vec::new();
        save_each(&file, &|_| String::new(), saving, output, made, sheet, &pieces, original, mask.as_deref().map(|mask| &mask[..]), parts.keep.as_ref(), &mut new)?;
        return Ok(new);
    }
    let cropped;
    let mut corner = [0, 0];
    if output.trim
        && let Some(area) = visible_area(sheet)
    {
        if output.bleed {
            cropped = cut_sheet(sheet, area);
            parts.art = Some(Art::Picture(&cropped));
        }
        corner = [area[0], area[1]];
        parts = Parts { art: parts.art, ..parts.cropped(area, output) };
    }
    let group;
    if pieces.len() > 1
        && let Some(Art::Picture(whole)) = parts.art
    {
        group = write::Group { sheet: whole, pieces: grouped(sheet, &pieces, corner) };
        parts.art = Some(Art::Grouped(&group));
    }
    let mut new = Vec::new();
    save_files(&file, "", saving, output, made, parts, &mut new)?;
    Ok(new)
}

/// The logos of a sheet as pictures without the marks, each with its place on the sheet
/// when it starts at `corner`. The marks go in groups of their own, as the mask has them too.
pub fn grouped(sheet: &Sheet, pieces: &[Piece], corner: [usize; 2]) -> Vec<(Sheet, [usize; 2])> {
    let place = |area: [usize; 4]| [area[0].saturating_sub(corner[0]), area[1].saturating_sub(corner[1])];
    let one = |piece: &Piece| (piece.cut(sheet), place(piece.area));
    let mut all: Vec<_> = pieces.par_iter().map(one).collect();
    all.extend(mark_areas(sheet).into_iter().map(|area| (only_marks(sheet, area), place(area))));
    all
}

/// Where the registration marks are, each group of marks that are close together apart.
fn mark_areas(sheet: &Sheet) -> Vec<[usize; 4]> {
    const NEAR: usize = 16;
    let wide = sheet.width.div_ceil(NEAR);
    let mut cells: HashMap<usize, [usize; 4]> = HashMap::new();
    for &(at, _) in &sheet.marks {
        let (x, y) = (at % sheet.width, at / sheet.width);
        let cell = cells.entry(y / NEAR * wide + x / NEAR).or_insert([x, y, x + 1, y + 1]);
        *cell = crate::single::around_both(*cell, [x, y, x + 1, y + 1]);
    }
    // Cells that touch, also on a corner, are one group.
    let mut areas = Vec::new();
    while let Some(&start) = cells.keys().next() {
        let mut area = cells.remove(&start).expect("just found");
        let mut todo = vec![start];
        while let Some(cell) = todo.pop() {
            let (cx, cy) = ((cell % wide) as i64, (cell / wide) as i64);
            for (dx, dy) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)] {
                let (nx, ny) = (cx + dx, cy + dy);
                if nx < 0 || ny < 0 || nx >= wide as i64 {
                    continue;
                }
                let next = ny as usize * wide + nx as usize;
                if let Some(more) = cells.remove(&next) {
                    area = crate::single::around_both(area, more);
                    todo.push(next);
                }
            }
        }
        areas.push(area);
    }
    areas.sort_unstable();
    areas
}

/// The marks in a part of a sheet, as they are painted on it, and nothing else.
fn only_marks(sheet: &Sheet, [left, top, right, bottom]: [usize; 4]) -> Sheet {
    let mut part = sheet.part(right - left, bottom - top);
    for &(at, _) in &sheet.marks {
        let (x, y) = (at % sheet.width, at / sheet.width);
        if (left..right).contains(&x) && (top..bottom).contains(&y) {
            part.pixels[(y - top) * part.width + x - left] = sheet.pixels[at];
        }
    }
    part
}

/// Saves each logo of a sheet in files of its own, numbered in reading order. `original` is
/// of the same size, and the mask belongs to the sheet. `label` gives what comes after the
/// name of the artwork for each, before its number.
#[allow(clippy::too_many_arguments)]
pub fn save_each(
    file: &Path,
    label: &dyn Fn(&Piece) -> String,
    saving: &Saving,
    output: Output,
    made: &mut Made,
    sheet: &Sheet,
    pieces: &[Piece],
    original: Option<&Sheet>,
    mask: Option<&[Shape]>,
    keep: Option<&Keep>,
    new: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let size = (sheet.width, sheet.height);
    for (number, piece) in pieces.iter().enumerate() {
        let area = piece.area;
        let cropped = output.bleed.then(|| piece.cut(sheet));
        let mask = mask.map(|mask| {
            let near = |shape: &&Shape| bounds(std::iter::once(*shape)).is_some_and(|b| piece.parts.iter().any(|&part| overlap(b, part)));
            (Cow::Owned(mask.iter().filter(near).cloned().collect::<Vec<_>>()), size)
        });
        let parts = Parts {
            original: original.filter(|_| output.original).map(Cow::Borrowed),
            art: cropped.as_ref().map(Art::Picture),
            mask,
            line_up: LineUp::NOTHING,
            keep: keep.map(|keep| Keep { pieces: piece.parts.clone(), ..keep.clone() }),
        };
        let parts = Parts { art: parts.art, ..parts.cropped(area, output) };
        save_files(file, &format!("{} logo {}", label(piece), number + 1), saving, output, made, parts, new)?;
    }
    Ok(())
}

/// Logos of a file that are saved in one group: for each such group, a place in each of
/// its logos, in pixels of the sheet.
static JOINS: std::sync::Mutex<std::collections::BTreeMap<PathBuf, Vec<Vec<[usize; 2]>>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

pub fn joins_of(file: &Path) -> Vec<Vec<[usize; 2]>> {
    JOINS.lock().unwrap_or_else(|broken| broken.into_inner()).get(file).cloned().unwrap_or_default()
}

pub fn set_joins(file: &Path, joins: Vec<Vec<[usize; 2]>>) {
    JOINS.lock().unwrap_or_else(|broken| broken.into_inner()).insert(file.to_owned(), joins);
}

/// Logos that are saved in one group: the box around them all, and the box of each.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub area: [usize; 4],
    pub parts: Vec<[usize; 4]>,
}

impl Piece {
    pub fn one(area: [usize; 4]) -> Self {
        Self { area, parts: vec![area] }
    }

    /// The box of its logo at this place, if it has one there.
    pub fn part_at(&self, [x, y]: [usize; 2]) -> Option<[usize; 4]> {
        self.parts.iter().copied().find(|&[left, top, right, bottom]| (left..right).contains(&x) && (top..bottom).contains(&y))
    }

    pub fn holds(&self, at: [usize; 2]) -> bool {
        self.part_at(at).is_some()
    }

    /// The box around its logos without their bleed, going by the mask path of the sheet.
    pub fn without_bleed(&self, mask: &[Shape]) -> [usize; 4] {
        // The path can lie a pixel outside of a logo without bleed.
        let inside = |b: [usize; 4]| {
            self.parts.iter().any(|&[left, top, right, bottom]| b[0] + 1 >= left && b[1] + 1 >= top && b[2] <= right + 1 && b[3] <= bottom + 1)
        };
        let own = mask.iter().filter_map(|shape| bounds(std::iter::once(shape))).filter(|b| inside(*b));
        own.reduce(crate::single::around_both).unwrap_or(self.area)
    }

    /// Its pixels without the marks. A logo that is only in the box around it, and not
    /// one of its own, stays out.
    fn cut(&self, sheet: &Sheet) -> Sheet {
        let mut part = without_marks(cut_sheet(sheet, self.area), sheet, self.area);
        if self.parts.len() > 1 {
            let ([left, top, ..], wide) = (self.area, part.width);
            part.pixels.par_chunks_mut(wide).enumerate().for_each(|(y, row)| {
                for (x, pixel) in row.iter_mut().enumerate() {
                    if !self.holds([left + x, top + y]) {
                        *pixel = [0; 5];
                    }
                }
            });
        }
        part
    }
}

/// The group with a logo at this place. Where boxes overlap, the one with the smallest.
pub fn group_at(groups: &[Piece], at: [usize; 2]) -> Option<usize> {
    let size = |[left, top, right, bottom]: [usize; 4]| (right - left) * (bottom - top);
    (0..groups.len()).filter_map(|group| Some((group, size(groups[group].part_at(at)?)))).min_by_key(|(_, size)| *size).map(|(group, _)| group)
}

/// Puts the logos with these places in one group each: only those, also when others are
/// in the box around them.
pub fn join_pieces(pieces: Vec<[usize; 4]>, joins: &[Vec<[usize; 2]>]) -> Vec<Piece> {
    let mut groups: Vec<Piece> = pieces.into_iter().map(Piece::one).collect();
    for join in joins {
        let mut inside: Vec<usize> = join.iter().filter_map(|&place| group_at(&groups, place)).collect();
        inside.sort_unstable();
        inside.dedup();
        if inside.len() < 2 {
            continue;
        }
        for &at in inside[1..].iter().rev() {
            let other = groups.remove(at);
            let first = &mut groups[inside[0]];
            first.area = crate::single::around_both(first.area, other.area);
            first.parts.extend(other.parts);
        }
    }
    groups
}

/// The logos of one size of a logo, `logo` on its sheet, in the same groups as those of
/// another size, `like` with its logo at `like_logo`: the smallest, so that every size
/// is grouped the same. Logos far apart in a large size can be close together in a small
/// one, and its bleed, which is as wide at every size, joins them.
pub fn groups_like(pieces: Vec<[usize; 4]>, logo: [usize; 4], like: &[Piece], like_logo: [usize; 4]) -> Vec<Piece> {
    let [l, t, r, b] = logo.map(|v| v as f64);
    let [ll, lt, lr, lb] = like_logo.map(|v| v as f64);
    let (rx, ry) = ((lr - ll) / (r - l).max(1.0), (lb - lt) / (b - t).max(1.0));
    // How much of a box on this size, in the place it has on the other one, a box there covers.
    let covered = |[pl, pt, pr, pb]: [usize; 4], [ol, ot, or, ob]: [usize; 4]| {
        let [pl, pt, pr, pb] = [ll + (pl as f64 - l) * rx, lt + (pt as f64 - t) * ry, ll + (pr as f64 - l) * rx, lt + (pb as f64 - t) * ry];
        let wide = pr.min(or as f64) - pl.max(ol as f64);
        let high = pb.min(ob as f64) - pt.max(ot as f64);
        wide.max(0.0) * high.max(0.0)
    };
    // Each logo goes with the group it covers most of there. Its middle alone can be wrong:
    // the middle of a ring is the dot inside it.
    let mut groups: Vec<Piece> = Vec::new();
    let mut made_of: Vec<Option<usize>> = vec![None; like.len()];
    for piece in pieces {
        let over = (0..like.len()).map(|group| (group, like[group].parts.iter().map(|part| covered(piece, *part)).sum::<f64>()));
        let best = over.filter(|(_, area)| *area > 0.0).max_by(|a, b| a.1.total_cmp(&b.1)).map(|(group, _)| group);
        match best.and_then(|group| made_of[group].map(|at| (group, at))) {
            Some((_, at)) => {
                let joined = &mut groups[at];
                joined.area = crate::single::around_both(joined.area, piece);
                joined.parts.push(piece);
            }
            None => {
                if let Some(group) = best {
                    made_of[group] = Some(groups.len());
                }
                groups.push(Piece::one(piece));
            }
        }
    }
    groups
}

/// Where the logos on a sheet are, apart from each other and from the marks, in the
/// order they are read: rows from the top, and from the left in each row.
pub fn pieces_of(sheet: &Sheet) -> Vec<[usize; 4]> {
    let cell = 8;
    let (w, h) = (sheet.width, sheet.height);
    let (wide, high) = (w.div_ceil(cell), h.div_ceil(cell));
    let marks: std::collections::HashSet<usize> = sheet.marks.iter().map(|&(at, _)| at).collect();
    let with_marks: std::collections::HashSet<usize> = marks.iter().map(|at| at / w / cell * wide + at % w / cell).collect();
    // Squares with something in them. Those with a mark only count for what isn't the mark.
    let full: Vec<bool> = (0..wide * high)
        .into_par_iter()
        .map(|square| {
            let (cx, cy) = (square % wide * cell, square / wide * cell);
            let marked = with_marks.contains(&square);
            (cy..(cy + cell).min(h)).any(|y| {
                (cx..(cx + cell).min(w)).any(|x| sheet.pixels[y * w + x][4] > 0 && !(marked && marks.contains(&(y * w + x))))
            })
        })
        .collect();
    let mut seen = vec![false; wide * high];
    let mut found: Vec<([usize; 4], usize)> = Vec::new();
    for start in 0..full.len() {
        if !full[start] || seen[start] {
            continue;
        }
        seen[start] = true;
        let (mut todo, mut area, mut count) = (vec![start], [usize::MAX, usize::MAX, 0, 0], 0);
        while let Some(at) = todo.pop() {
            let (x, y) = (at % wide, at / wide);
            area = [area[0].min(x), area[1].min(y), area[2].max(x + 1), area[3].max(y + 1)];
            count += 1;
            for ny in y.saturating_sub(1)..(y + 2).min(high) {
                for nx in x.saturating_sub(1)..(x + 2).min(wide) {
                    let near = ny * wide + nx;
                    if full[near] && !seen[near] {
                        seen[near] = true;
                        todo.push(near);
                    }
                }
            }
        }
        found.push((area, count));
    }
    // Specks go with the logo they are closest to.
    let largest = found.iter().map(|(_, count)| *count).max().unwrap_or(0);
    let (mut big, small): (Vec<_>, Vec<_>) = found.into_iter().partition(|(_, count)| *count * 50 >= largest);
    for (speck, _) in small {
        let gap = |a: &[usize; 4]| {
            let dx = a[0].saturating_sub(speck[2]).max(speck[0].saturating_sub(a[2]));
            let dy = a[1].saturating_sub(speck[3]).max(speck[1].saturating_sub(a[3]));
            dx.max(dy)
        };
        if let Some((closest, _)) = big.iter_mut().min_by_key(|(area, _)| gap(area)) {
            *closest = crate::single::around_both(*closest, speck);
        }
    }
    let mut areas: Vec<[usize; 4]> = big
        .into_iter()
        .map(|([l, t, r, b], _)| [l * cell, t * cell, (r * cell).min(w), (b * cell).min(h)])
        .collect();
    // Tight around what is there.
    for area in &mut areas {
        let part = cut_sheet(sheet, *area);
        if let Some([l, t, r, b]) = visible_area(&part) {
            *area = [area[0] + l, area[1] + t, area[0] + r, area[1] + b];
        }
    }
    // A logo is on the row of another if their middles are within the height of the smaller.
    areas.sort_by_key(|a| (a[1] + a[3]) / 2);
    let mut rows: Vec<Vec<[usize; 4]>> = Vec::new();
    for area in areas {
        let middle = (area[1] + area[3]) / 2;
        match rows.last_mut().filter(|row| row.iter().any(|o| (o[1]..o[3]).contains(&middle))) {
            Some(row) => row.push(area),
            None => rows.push(vec![area]),
        }
    }
    rows.into_iter().flat_map(|mut row| {
        row.sort_by_key(|a| a[0]);
        row
    }).collect()
}

pub fn overlap(a: [usize; 4], b: [usize; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// A part of a sheet without the marks that are painted on it.
fn without_marks(mut part: Sheet, sheet: &Sheet, [left, top, right, bottom]: [usize; 4]) -> Sheet {
    for (&(at, _), under) in sheet.marks.iter().zip(&sheet.under_marks) {
        let (x, y) = (at % sheet.width, at / sheet.width);
        if (left..right).contains(&x) && (top..bottom).contains(&y) {
            part.pixels[(y - top) * part.width + x - left] = *under;
        }
    }
    part
}

/// What can be saved of one artwork. All of the same size, unless they get their own
/// files.
pub struct Parts<'a> {
    pub original: Option<Cow<'a, Sheet>>,
    pub art: Option<Art<'a>>,
    /// With the size of its page.
    pub mask: Option<(Cow<'a, [Shape]>, (usize, usize))>,
    /// What makes the mask as large as the artwork.
    pub line_up: LineUp,
    /// Vector artwork that is kept as it is.
    pub keep: Option<Keep>,
}

/// Vector artwork that is kept as it is: on top of the picture with bleed, and as the mask.
#[derive(Clone)]
pub struct Keep {
    pub art: Option<Arc<crate::keep::Kept>>,
    pub mask: Option<Arc<crate::keep::Kept>>,
    /// Only where the logos are, so that left out marks stay out. In pixels of the sheet.
    pub pieces: Vec<[usize; 4]>,
    /// The part of the sheet that is saved.
    pub area: [usize; 4],
    /// Where the page goes on the sheet, as `write::Vector` has it.
    pub place: [f64; 3],
}

impl Parts<'_> {
    /// Only this part of the original and the mask. An original that is saved by itself
    /// needs no room for bleed.
    pub fn cropped(self, area @ [left, top, right, bottom]: [usize; 4], output: Output) -> Self {
        let original = self.original.map(|sheet| {
            let own = if output.original_inside() { None } else { visible_area(&sheet) };
            Cow::Owned(cut_sheet(&sheet, own.unwrap_or(area)))
        });
        let mask = self.mask.map(|(shapes, _)| (Cow::Owned(shifted(&shapes, [left, top])), (right - left, bottom - top)));
        let keep = self.keep.map(|keep| Keep { area, ..keep });
        Self { original, mask, keep, ..self }
    }
}

/// Saves these, on their own or together. `label` comes after the name of the artwork,
/// and the files are added to those that are new.
pub fn save_files(
    file: &Path,
    label: &str,
    saving: &Saving,
    output: Output,
    made: &mut Made,
    parts: Parts,
    new: &mut Vec<PathBuf>,
) -> Result<(), String> {
    make_folder(&saving.folder_for(file))?;
    let mut place = |ending: &str| {
        let to = free_place(file, saving, &format!("{label}{ending}"), made, new);
        new.push(to.clone());
        made.insert(to.clone(), file.to_owned());
        to
    };
    let Parts { mut original, art, mask, line_up, keep } = parts;
    let one_file = output.one_file();
    // Vector artwork kept as it is, on top of the bleed, and in the mask.
    fn vector_of<'k>(keep: &'k Keep, kept: Option<&'k crate::keep::Kept>) -> Option<write::Vector<'k>> {
        Some(write::Vector { kept: kept?, clip: &keep.pieces, area: keep.area, place: keep.place })
    }
    let (art_vector, mask_vector) = match &keep {
        Some(keep) => (vector_of(keep, keep.art.as_deref()), vector_of(keep, keep.mask.as_deref())),
        None => (None, None),
    };
    let plain = art;
    let art = match (&plain, art_vector) {
        (Some(inner), Some(vector)) => Some(Art::WithVector(inner, vector)),
        _ => plain,
    };
    // Along the outside of the bleed.
    let around = art.filter(|_| output.path).map(|art| trace(&art.sheet()));
    let around = around.as_deref();
    if one_file {
        // From the bottom up.
        let below = original.take_if(|_| output.original_inside());
        let below = below.as_ref().map(|sheet| ("Original", Art::Picture(sheet)));
        let arts: Vec<(&str, Art)> = below.into_iter().chain(art.map(|art| ("Artwork", art))).collect();
        let mask = mask.as_ref().map(|(mask, _)| (&mask[..], line_up));
        let mask_vector = mask_vector.filter(|_| mask.is_some());
        write::save_together(&arts, around, mask, mask_vector, &place(&saving.together_ending)).map_err(not_saved)?;
    }
    if let Some(art) = art.filter(|_| !one_file) {
        write::save_art(art, around, &place(&saving.bleed_ending)).map_err(not_saved)?;
    }
    if let Some((mask, size)) = mask.as_ref().filter(|_| !one_file) {
        write::save_mask(mask, line_up, *size, mask_vector, &place(&saving.mask_ending)).map_err(not_saved)?;
    }
    if let Some(original) = original {
        write::save_pdf(&original, &place(&saving.original_ending)).map_err(not_saved)?;
    }
    Ok(())
}

fn not_saved(e: std::io::Error) -> String {
    format!("Couldn't save the file: {e}")
}

fn make_folder(folder: &Path) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("Couldn't use the folder {}: {e}", folder.display()))
}

/// The first name that isn't taken. Files made earlier by this app are replaced,
/// but not the other file of this artwork, one made from different artwork since
/// the app was opened, or anyone else's.
fn free_place(artwork: &Path, saving: &Saving, ending: &str, made: &Made, new: &[PathBuf]) -> PathBuf {
    (1..)
        .map(|number| saving.place(artwork, ending, number))
        .find(|to| {
            let ours = || is_ours(to) && made.get(to).is_none_or(|from| from == artwork);
            !new.contains(to) && (!to.exists() || ours())
        })
        .expect("there is always a free number")
}

/// Whether this app made the file, going by the signature near its end.
pub fn is_ours(file: &Path) -> bool {
    let read = || -> std::io::Result<bool> {
        let mut file = std::fs::File::open(file)?;
        let size = file.metadata()?.len();
        file.seek(SeekFrom::Start(size.saturating_sub(1024)))?;
        let mut end = Vec::new();
        file.read_to_end(&mut end)?;
        Ok(end.windows(write::SIGNATURE.len()).any(|w| w == write::SIGNATURE.as_bytes()))
    };
    read().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory in use now and at most so far, in MB.
    fn memory_now() -> (usize, usize) {
        use windows::Win32::System::{ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS}, Threading::GetCurrentProcess};
        let mut counters = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
        // SAFETY: the struct says how large it is.
        let _ = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
        (counters.PagefileUsage >> 20, counters.PeakPagefileUsage >> 20)
    }

    /// Set LOOK_IN to a file to see how much memory each step of opening it takes.
    #[test]
    #[ignore = "needs a real file"]
    fn memory_of_a_real_file() {
        let file = PathBuf::from(std::env::var("LOOK_IN").unwrap());
        println!("start: {:?}", memory_now());
        let (before, _) = open(&file, true, false).unwrap();
        let sheet = before.preview.sheet();
        println!("opened {}x{}: {:?}", sheet.width, sheet.height, memory_now());
        let mask = trace(before.preview.sheet());
        println!("mask: {:?}", memory_now());
        let after = Preview::new(with_bleed(&before, 3.0, &[], &[]));
        println!("with bleed: {:?}", memory_now());
        drop((mask, after, before));
        println!("all dropped: {:?}", memory_now());
    }

    /// The same, made on one thread and let go on another, like the app does.
    #[test]
    #[ignore = "needs a real file"]
    fn memory_across_threads() {
        let file = PathBuf::from(std::env::var("LOOK_IN").unwrap());
        let (give, made) = std::sync::mpsc::channel();
        let (poke, poked) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let (before, _) = open(&file, true, false).unwrap();
            let after = Preview::new(with_bleed(&before, 3.0, &[], &[]));
            give.send((before, after)).unwrap();
            poked.recv().unwrap();
            // SAFETY: only asks the allocator to hand back what it doesn't use.
            unsafe { libmimalloc_sys::mi_collect(true) };
        });
        let pictures = made.recv().unwrap();
        println!("made: {:?}", memory_now());
        drop(pictures);
        println!("dropped here: {:?}", memory_now());
        let start = std::time::Instant::now();
        hand_back_if_let_go();
        println!("the window went on after {:?}", start.elapsed());
        while HANDING_BACK.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        println!("handed back after {:?}: {:?}", start.elapsed(), memory_now());
        poke.send(()).unwrap();
        worker.join().unwrap();
        println!("handed back by the maker: {:?}", memory_now());
    }

    /// Set LOOK_IN to a file and LOOK_OUT to a folder to see what is found on a real sheet: a
    /// small picture with the logos in boxes, and the marks in red.
    #[test]
    #[ignore = "needs a real file"]
    fn look_at_a_real_file() {
        let file = PathBuf::from(std::env::var("LOOK_IN").unwrap());
        let start = std::time::Instant::now();
        let sheet = load(&file, false).unwrap();
        println!("{}x{} in {:.1?}, {} mark pixels", sheet.width, sheet.height, start.elapsed(), sheet.marks.len());
        let logos = Arc::new(Logos::find(&sheet));
        let suspects = suspects(&sheet, &logos);
        println!("{} logos, {} with bad bleed", logos.count(), suspects.len());
        for suspect in &suspects {
            let [l, t, r, b] = suspect.bad.area;
            println!("  logo {} at {l},{t} {}x{} score {:.0}", suspect.bad.logo, r - l, b - t, suspect.bad.score);
        }
        let step = 6;
        let (w, h) = (sheet.width / step, sheet.height / step);
        let mut picture = image::RgbImage::new(w as u32, h as u32);
        for y in 0..h {
            for x in 0..w {
                let at = y * step * sheet.width + x * step;
                let [r, g, b, a] = sheet.visible(at);
                let mix = |v: u8| ((u32::from(v) * u32::from(a) + 255 * (255 - u32::from(a))) / 255) as u8;
                picture.put_pixel(x as u32, y as u32, image::Rgb([mix(r), mix(g), mix(b)]));
            }
        }
        for &(at, _) in &sheet.marks {
            let (x, y) = (at % sheet.width / step, at / sheet.width / step);
            if x < w && y < h {
                picture.put_pixel(x as u32, y as u32, image::Rgb([255, 0, 0]));
            }
        }
        for logo in 0..logos.count() {
            let [l, t, r, b] = logos.area(logo).map(|v| v / step);
            let colour = if suspects.iter().any(|s| s.bad.logo == logo) { [230, 0, 200] } else { [0, 170, 255] };
            for x in l..r.min(w) {
                for y in [t, b.saturating_sub(1)] {
                    if y < h { picture.put_pixel(x as u32, y as u32, image::Rgb(colour)) }
                }
            }
            for y in t..b.min(h) {
                for x in [l, r.saturating_sub(1)] {
                    if x < w { picture.put_pixel(x as u32, y as u32, image::Rgb(colour)) }
                }
            }
        }
        let name = file.file_stem().unwrap().to_string_lossy().into_owned();
        let out = PathBuf::from(std::env::var("LOOK_OUT").unwrap());
        picture.save(out.join(format!("{name}.png"))).unwrap();
        // Where something is, in black, and what is nearly see-through in grey, for the area
        // asked for, in full size.
        if let Ok(area) = std::env::var("LOOK_AREA") {
            let [l, t, r, b]: [usize; 4] = area.split(',').map(|v| v.parse().unwrap()).collect::<Vec<_>>().try_into().unwrap();
            let mut map = image::RgbImage::new((r - l) as u32, (b - t) as u32);
            for y in t..b {
                for x in l..r {
                    let p = sheet.pixels[y * sheet.width + x];
                    let [rr, g, bb, _] = sheet.visible(y * sheet.width + x);
                    let colour = match p[4] {
                        0 => [255, 255, 255],
                        200.. if rr > 235 && g > 235 && bb > 235 => [0, 200, 255],
                        200.. => [0, 0, 0],
                        _ => [255, 120, 0],
                    };
                    map.put_pixel((x - l) as u32, (y - t) as u32, image::Rgb(colour));
                }
            }
            map.save(out.join(format!("{name} area.png"))).unwrap();
        }
    }

    /// Set SAVE_IN to a file to save its bleed and mask next to it, without any fixes.
    #[test]
    #[ignore = "needs a real file"]
    fn save_a_real_file() {
        let file = PathBuf::from(std::env::var("SAVE_IN").unwrap());
        let todo = ToSave { file, own: None, fixes: Vec::new(), lassos: Vec::new(), before: None, after: None, mask: None };
        let start = std::time::Instant::now();
        let made = save(todo, 1.0, &Saving::default(), &mut Made::new()).unwrap();
        println!("{made:?} in {:.2?}", start.elapsed());
    }

    #[test]
    fn each_logo_on_a_sheet_is_found_on_its_own() {
        let mut sheet = Sheet::new(400, 300);
        let mut fill = |[l, t, r, b]: [usize; 4]| {
            for y in t..b {
                for x in l..r {
                    sheet.pixels[y * 400 + x] = [0, 0, 0, 255, 255];
                }
            }
        };
        // Two on the top row, the right one a little lower, with a dot over the left one.
        fill([20, 40, 120, 100]);
        fill([60, 22, 64, 26]);
        fill([200, 50, 380, 110]);
        fill([30, 200, 100, 280]);
        // A mark in the corner doesn't count.
        fill([2, 2, 8, 8]);
        sheet.marks = (0..6).flat_map(|y| (0..6).map(move |x| ((2 + y) * 400 + 2 + x, [0, 0, 0, 255, 255]))).collect();
        assert_eq!(pieces_of(&sheet), [[20, 22, 120, 100], [200, 50, 380, 110], [30, 200, 100, 280]]);
    }

    #[test]
    fn saving_never_replaces_other_peoples_files() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-names-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut saving = Saving::default();
        let mut made = Made::new();
        // Artwork that this app didn't make.
        let artwork = |name: &str| {
            let file = folder.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            write::save_pdf(&Sheet::new(40, 40), &file).unwrap();
            std::fs::write(&file, unsigned(&std::fs::read(&file).unwrap())).unwrap();
            ToSave { file, own: None, fixes: Vec::new(), lassos: Vec::new(), before: None, after: None, mask: None }
        };
        let in_folder = |names: &[&str]| names.iter().map(|name| folder.join(name)).collect::<Vec<_>>();

        // Someone else's file stays, ours is replaced.
        std::fs::write(folder.join("cat mask.pdf"), "someone else's").unwrap();
        for _ in 0..2 {
            let new = save(artwork("cat - original.pdf"), 0.6, &saving, &mut made).unwrap();
            assert_eq!(new, in_folder(&["cat bleed.pdf", "cat mask 2.pdf"]));
            assert!(new.iter().all(|file| is_ours(file)));
        }
        assert_eq!(std::fs::read(folder.join("cat mask.pdf")).unwrap(), b"someone else's");
        assert!(load(&folder.join("cat bleed.pdf"), false).is_err());

        // With nothing added, neither the artwork nor the other file is lost.
        (saving.bleed_ending, saving.mask_ending) = (String::new(), String::new());
        let new = save(artwork("dog.pdf"), 0.6, &saving, &mut made).unwrap();
        assert_eq!(new, in_folder(&["dog 2.pdf", "dog 3.pdf"]));
        assert!(!is_ours(&folder.join("dog.pdf")));

        // Both in one file.
        saving.bleed.together = true;
        let new = save(artwork("fox.pdf"), 0.6, &saving, &mut made).unwrap();
        assert_eq!(new, in_folder(&["fox bleed and mask.pdf"]));

        // Artwork with the same name from two places, saved in one new folder.
        let only_bleed = Output { mask: false, together: true, ..Output::BOTH };
        saving = Saving { folder: Some(folder.join("out/new")), grouped: true, bleed: only_bleed, ..Saving::default() };
        let first = save(artwork("a/cow.pdf"), 0.6, &saving, &mut made).unwrap();
        let second = save(artwork("b/cow.pdf"), 0.6, &saving, &mut made).unwrap();
        assert_eq!(first, in_folder(&["out/new/cow/cow bleed.pdf"]));
        assert_eq!(second, in_folder(&["out/new/cow/cow bleed 2.pdf"]));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn everything_can_be_cut_off_and_gets_a_path() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-options-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut sheet = Sheet::new(400, 300);
        for y in 100..180 {
            sheet.pixels[y * 400 + 150..][..100].fill([0, 250, 0, 0, 255]);
        }
        let file = folder.join("pink.pdf");
        write::save_artwork(&sheet, DPI, &file).unwrap();
        let mut made = Made::new();
        let mut try_save = |output: Output, only_marked: bool| {
            let line_up = LineUp { dots: true, frame: false, only_marked };
            let saving = Saving { bleed: output, line_up, ..Saving::default() };
            let todo = ToSave { file: file.clone(), own: None, fixes: Vec::new(), lassos: Vec::new(), before: None, after: None, mask: None };
            save(todo, 12.0 / DPI as f32 * 25.4, &saving, &mut made).unwrap()
        };
        let size = |file: &Path| {
            let sheet = read_sheet(file, false).unwrap();
            (sheet.width, sheet.height, sheet.pixels.iter().filter(|pixel| pixel[4] > 127).count())
        };
        let all = Output { original: true, ..Output::BOTH };
        let new = try_save(all, false);
        let [bleed, mask, original] = [0, 1, 2].map(|at| size(&new[at]));
        assert!((bleed.0, bleed.1) == (400, 300) && bleed.2 > 124 * 104 - 200);
        assert_eq!((original, (mask.0, mask.1)), ((400, 300, 8000), (400, 300)));
        // In the spot colour of the mask, a corner dot is read as a registration mark.
        let dots = |file: &Path| {
            let sheet = read_sheet(file, false).unwrap();
            sheet.pixels[0][4] > 0 || sheet.marks.iter().any(|&(at, _)| at == 0)
        };
        assert!(dots(&new[1]));
        // It has no registration marks.
        assert!(!dots(&try_save(all, true)[1]));

        let cut = Output { trim: true, path: true, ..all };
        let new = try_save(cut, true);
        let [trimmed, mask, original] = [0, 1, 2].map(|at| size(&new[at]));
        assert!(trimmed.2.abs_diff(bleed.2) < 80, "{trimmed:?} {bleed:?}");
        assert!((trimmed.0, trimmed.1) == (124, 104) && (mask.0, mask.1) == (124, 104) && original == (100, 80, 8000));
        let sheet = read_sheet(&new[1], false).unwrap();
        let filled = |at: usize| sheet.pixels[at][4] > 0 || sheet.marks.iter().any(|&(mark, _)| mark == at);
        assert_eq!([5, 20, 110, 118].map(|x| filled(50 * 124 + x)), [false, true, true, false]);
        // In one file they are all as large.
        let new = try_save(Output { together: true, ..cut }, true);
        assert!(new.len() == 1 && size(&new[0]) == trimmed, "{:?}", size(&new[0]));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_larger_size_falls_apart_into_the_same_groups() {
        // Two blocks 6 pixels apart, and a third far off, at one and three times the size.
        let sheet_at = |times: usize| {
            let mut sheet = Sheet::new(400 * times, 100 * times);
            for y in 20 * times..80 * times {
                for x in (20 * times..100 * times).chain(106 * times..180 * times).chain(300 * times..380 * times) {
                    sheet.pixels[y * 400 * times + x] = [0, 0, 0, 255, 255];
                }
            }
            sheet
        };
        assert_eq!(pieces_of(&sheet_at(1)).len(), 2);
        assert_eq!(pieces_of(&sheet_at(3)).len(), 3, "the gap is wider in pixels");
        let small = join_pieces(pieces_of(&sheet_at(1)), &[]);
        let large = groups_like(pieces_of(&sheet_at(3)), [60, 60, 1140, 240], &small, [20, 20, 380, 80]);
        assert_eq!(large.len(), 2, "as the small one");
        assert_eq!(large.iter().map(|group| group.parts.len()).collect::<Vec<_>>(), [2, 1]);
    }

    #[test]
    fn joining_two_logos_leaves_one_between_them_alone() {
        let mut sheet = Sheet::new(400, 300);
        let mut fill = |[left, top, right, bottom]: [usize; 4], ink: u8| {
            for y in top..bottom {
                for x in left..right {
                    sheet.pixels[y * 400 + x] = [ink, 0, 0, 0, 255];
                }
            }
        };
        let (a, b, between) = ([20, 20, 80, 80], [300, 200, 380, 280], [160, 120, 220, 170]);
        fill(a, 10);
        fill(b, 20);
        fill(between, 30);
        let pieces = pieces_of(&sheet);
        assert_eq!(pieces.len(), 3);
        let groups = join_pieces(pieces, &[vec![[50, 50], [340, 240]]]);
        assert_eq!(groups.len(), 2);
        let joined = groups.iter().find(|group| group.parts.len() == 2).unwrap();
        assert!(joined.holds([50, 50]) && joined.holds([340, 240]) && !joined.holds([190, 140]));
        assert_eq!(group_at(&groups, [190, 140]).map(|at| groups[at].parts.len()), Some(1));
        // Only the two go in its picture.
        let [left, top, ..] = joined.area;
        let cut = joined.cut(&sheet);
        let ink = |x: usize, y: usize| cut.pixels[(y - top) * cut.width + x - left];
        assert_eq!((ink(50, 50)[0], ink(340, 240)[0], ink(190, 140)[4]), (10, 20, 0));
    }

    #[test]
    fn grouped_logos_keep_the_marks_like_the_mask() {
        let mut sheet = Sheet::new(400, 300);
        let mut fill = |[l, t, r, b]: [usize; 4]| {
            for y in t..b {
                sheet.pixels[y * 400 + l..y * 400 + r].fill([0, 250, 0, 0, 255]);
            }
        };
        fill([100, 100, 180, 160]);
        fill([220, 100, 300, 160]);
        // A cross in two corners, and a dot just next to the top one.
        let cross = |x: usize, y: usize| (0..9).flat_map(move |i| [(y + 4) * 400 + x + i, (y + i) * 400 + x + 4]);
        sheet.marks = cross(2, 2).chain(cross(389, 289)).chain([16 * 400 + 16]).map(|at| (at, [0, 0, 0, 255, 255])).collect();
        crate::bleed::paint_marks(&mut sheet);
        assert_eq!(mark_areas(&sheet), [[2, 2, 17, 17], [389, 289, 398, 298]]);
        let pieces = grouped(&sheet, &pieces_of(&sheet).into_iter().map(Piece::one).collect::<Vec<_>>(), [0, 0]);
        assert_eq!(pieces.len(), 4);
        let (top, at) = &pieces[2];
        assert_eq!(*at, [2, 2]);
        assert_eq!(top.pixels[4 * top.width][4], 255);
        assert_eq!(top.pixels.iter().filter(|p| p[4] > 0).count(), 18);
        // The logos have no marks in them.
        assert!(pieces[..2].iter().all(|(piece, _)| piece.pixels.iter().all(|p| p[1] == 250 || p[4] == 0)));
    }

    /// Takes this app's signature out of a file, without moving anything.
    fn unsigned(pdf: &[u8]) -> Vec<u8> {
        let sign = write::SIGNATURE.as_bytes();
        let mut pdf = pdf.to_vec();
        for at in 0..pdf.len() - sign.len() {
            if pdf[at..].starts_with(sign) {
                pdf[at + 1] = b'X';
            }
        }
        pdf
    }

    /// Set BLEED_FILES (separated by |) and BLEED_MM to try real files.
    #[test]
    #[ignore = "needs real artwork"]
    fn real_files() {
        let mm: f32 = std::env::var("BLEED_MM").map_or(0.6, |v| v.parse().unwrap());
        for file in std::env::var("BLEED_FILES").unwrap().split('|') {
            let start = std::time::Instant::now();
            let mut sheet = load(Path::new(file), false).unwrap();
            let read = start.elapsed();
            // Set BLEED_AT to a place on the sheet, how far to clean that logo, and
            // how much to even out its bleed, or -1.
            let set: Vec<f32> = std::env::var("BLEED_AT")
                .map_or(Vec::new(), |v| v.split(',').map(|v| v.parse().unwrap()).collect());
            let start = std::time::Instant::now();
            let logos = Arc::new(Logos::find(&sheet));
            let suspects = suspects(&sheet, &logos);
            println!("{} logos, {} with bad bleed, found in {:.2?}", logos.count(), suspects.len(), start.elapsed());
            let all: Vec<usize> = (0..logos.count()).collect();
            let start = std::time::Instant::now();
            let twins = twins(&sheet, &logos, &all);
            let pairs: Vec<_> = all.iter().zip(&twins).filter(|(a, b)| a != b).collect();
            println!("the same: {pairs:?} in {:.2?}", start.elapsed());
            for suspect in &suspects {
                let start = std::time::Instant::now();
                let (corner, original) = suspect.original.open();
                let opened = start.elapsed();
                let fix = Fix { clean: 2, skip: 2, even: Some(0.5), ..Fix::nothing(suspect.bad.logo) };
                let start = std::time::Instant::now();
                let alone = change_bleed(&original, corner, pixels(mm), &logos, fix);
                let made = start.elapsed();
                let whole = change_bleed(&sheet, [0, 0], pixels(mm), &logos, fix);
                let same = (alone.left, alone.top) == (whole.left, whole.top) && alone.pixels == whole.pixels;
                let size = suspect.original.bytes() as f32 / 1e6;
                println!("  {:?}: {size:.1} MB, opened in {opened:.2?}, made in {made:.2?}, same: {same}", suspect.bad);
            }
            if std::env::var("BLEED_AUTO").is_ok() {
                let start = std::time::Instant::now();
                for suspect in &suspects {
                    let start = std::time::Instant::now();
                    let (corner, original) = suspect.original.open();
                    let opened = start.elapsed();
                    let fix = auto_fix(&original, corner, pixels(mm), &logos, suspect.bad.logo);
                    println!("  auto {} {:?} {:?} opened {opened:.2?} all {:.2?}", suspect.bad.logo, fix.map(|f| (f.clean, f.skip, f.even)), suspect.bad.area, start.elapsed());
                }
                println!("auto for all: {:.2?}", start.elapsed());
                continue;
            }
            (0..logos.count()).for_each(|i| println!("  {i} {:?}", logos.area(i)));
            let start = std::time::Instant::now();
            let fix = |s: &[f32]| Fix {
                skip: 0,
                logo: logos.near(s[0], s[1]).unwrap(),
                clean: s[2] as usize,
                even: Some(s[3]).filter(|v| *v >= 0.0),
                solid: None,
                lasso: 0,
            };
            let fixes: Vec<Fix> = set.chunks(4).map(fix).collect();
            if mm > 0.0 { add_bleed(&mut sheet, pixels(mm), &logos, &fixes) } else { paint_marks(&mut sheet) }
            println!("bleed: {:.2?}", start.elapsed());
            if let Some(fix) = fixes.first() {
                let start = std::time::Instant::now();
                let (before, _) = open(Path::new(file), false, false).unwrap();
                println!("open again: {:.2?}", start.elapsed());
                let start = std::time::Instant::now();
                let patch = change_bleed(before.preview.sheet(), [0, 0], pixels(mm), &logos, *fix);
                let made = start.elapsed();
                let same = |(i, pixel): (usize, &Option<_>)| {
                    let at = (patch.top + i / patch.width) * sheet.width + patch.left + i % patch.width;
                    pixel.is_none_or(|pixel| pixel == sheet.pixels[at])
                };
                println!("only {}: {made:.2?}, same: {}", fix.logo, patch.pixels.iter().enumerate().all(same));
                let start = std::time::Instant::now();
                let mut whole = Preview::new(sheet.clone());
                println!("whole preview: {:.2?}", start.elapsed());
                let start = std::time::Instant::now();
                whole.change(&patch);
                println!("change preview: {:.2?}", start.elapsed());
            }
            println!("{file}: read {read:.2?}, {} mark pixels", sheet.marks.len());
            if let Ok(to) = std::env::var("MASK_OUT") {
                let (opened, _) = open(Path::new(file), false, false).unwrap();
                let start = std::time::Instant::now();
                let shapes = trace(opened.preview.sheet());
                let count: usize = shapes.iter().map(|s| s.segments.len()).sum();
                println!("mask: {:.2?}, {} shapes, {count} segments", start.elapsed(), shapes.len());
                let name = Path::new(file).file_stem().unwrap().to_string_lossy().into_owned();
                let to = Path::new(&to).join(format!("{name}.pdf"));
                write::save_mask(&shapes, Saving::default().line_up, (sheet.width, sheet.height), None, &to).unwrap();
            }
            if let Ok(to) = std::env::var("BLEED_OUT") {
                let name = Path::new(file).file_stem().unwrap().to_string_lossy().into_owned();
                write::save_pdf(&sheet, &Path::new(&to).join(format!("{name}.pdf"))).unwrap();
            }
        }
    }
}
