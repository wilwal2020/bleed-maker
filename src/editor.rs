//! The tool bar, and the screen that is shown while one of its tools is used: to make a
//! part of the artwork its own file, and to take away a background or parts of a PDF.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    thread,
};

use eframe::egui::{
    self, Button, Color32, CursorIcon, Key, Label, Layout, PointerButton, Pos2, Rect, Response, RichText, Sense, Shape, Slider,
    Stroke, StrokeKind, Ui, Vec2, vec2,
};
use rayon::prelude::*;

use crate::{
    settings::Hold,
    bleed::paint_marks,
    edit::{self, Cut, Edits, Erase, MOST_FEATHER, MOST_REPAIR, MOST_SHAVE, MOST_SMOOTH},
    image_file,
    look::{bold, look, number, slide, tick},
    parts::{Canvas, Checkers, Spot, View, WHOLE_SHEET, file_name, primary, scroll_controls, status_line, view_buttons, warning_colour},
    picture::Picture,
    pieces,
    preview::Preview,
    pdf,
    read::{NO_PART, Parts, colour_pixels, cut_sheet, draw_page},
    sheet::{DPI, Sheet},
    worker::unless_it_breaks,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Move,
    Rectangle,
    Lasso,
    Corners,
    Background,
    Object,
}

impl Kind {
    pub const ALL: [Self; 6] = [Self::Move, Self::Rectangle, Self::Lasso, Self::Corners, Self::Background, Self::Object];

    fn name(self) -> &'static str {
        match self {
            Self::Move => "Move",
            Self::Rectangle => "Rectangle",
            Self::Lasso => "Lasso",
            Self::Corners => "Polygonal lasso",
            Self::Background => "Remove background",
            Self::Object => "Remove objects",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Self::Move => "Move and zoom, and click logos to fix their bleed",
            Self::Rectangle => "Select a rectangle, to make that part its own file",
            Self::Lasso => "Draw around a part, to make it its own file",
            Self::Corners => "Click corner by corner around a part, to make it its own file",
            Self::Background => "Click the background to make it see-through",
            Self::Object => "Click shapes, text or pictures of a PDF to leave them out",
        }
    }

    fn selects(self) -> bool {
        matches!(self, Self::Rectangle | Self::Lasso | Self::Corners)
    }
}

// ------------------------------------------------------------------- behind

enum Todo {
    /// Open the file if that isn't done, and draw it with these edits. It may already be
    /// drawn like that by the main window, and what it is made of may be wanted.
    Draw { file: PathBuf, keep_rgb: bool, edits: Edits, ready: Option<Arc<Preview>>, parts: bool },
    /// Find which click made this place see-through.
    Find { at: [f32; 2], cut: Cut },
    /// Draw the file as it is, with nothing taken away, to show how it was.
    Original { file: PathBuf, keep_rgb: bool },
    /// Forget what is open.
    Close,
}

enum News {
    Drawn(PathBuf, Edits, Result<Arc<Preview>, String>),
    Original(PathBuf, Result<Arc<Preview>, String>),
    /// What the page of a PDF is made of, and its size in pixels, with these left out.
    Parts(PathBuf, LeftOut, Arc<Parts>, [usize; 2]),
    Found(Option<usize>),
    /// A file made of a selection, and the size from the mail that it is to have.
    Separated(Result<PathBuf, String>, Option<usize>),
}

/// The parts of a PDF that are left out, and those that leave holes.
type LeftOut = (Vec<usize>, Vec<usize>);

fn left_out(edits: &Edits) -> LeftOut {
    (edits.hidden.clone(), edits.holes.clone())
}

/// What is open, before any background is taken away.
struct Base {
    file: PathBuf,
    keep_rgb: bool,
    left_out: LeftOut,
    sheet: Sheet,
}

/// Larger pages are only looked at in half their size to find what is where.
const LARGE: usize = 12_000_000;

fn open(file: &Path, keep_rgb: bool, (hidden, holes): &LeftOut) -> Result<Sheet, String> {
    if image_file::is_image(file) {
        // Its own colours are quicker to look at than inks.
        return Ok(image_file::open_plain(file)?.to_plain_sheet(true));
    }
    let edits = Edits { hidden: hidden.clone(), holes: holes.clone(), ..Edits::default() };
    Ok(draw_page(&pdf::open(file)?, None, keep_rgb, DPI, &edits, false)?.sheet)
}

/// The file, whether it keeps RGB, what is left out, and how many pixels it has.
type Asked = (PathBuf, bool, LeftOut, usize);

fn find_parts((file, keep_rgb, (hidden, holes), pixels): Asked) -> Result<(Parts, [usize; 2]), String> {
    let edits = Edits { hidden, holes, ..Edits::default() };
    let dpi = if pixels > LARGE { DPI / 2.0 } else { DPI };
    let drawn = draw_page(&pdf::open(&file)?, None, keep_rgb, dpi, &edits, true)?;
    let size = [drawn.sheet.width, drawn.sheet.height];
    Ok((drawn.parts.ok_or("It has no parts")?, size))
}

/// Finds what PDFs are made of, apart from the rest so that it holds nothing up. Only the
/// last one asked for matters.
fn find_all_parts(todo: &Receiver<Asked>, tell: &Sender<News>, wake: &impl Fn()) {
    while let Ok(first) = todo.recv() {
        let asked = todo.try_iter().last().unwrap_or(first);
        let (file, left_out) = (asked.0.clone(), asked.2.clone());
        if let Ok((parts, size)) = unless_it_breaks(|| find_parts(asked)) {
            let _ = tell.send(News::Parts(file, left_out, Arc::new(parts), size));
            wake();
        }
    }
}

fn work(todo: &Receiver<Todo>, tell: &Sender<News>, wake: &(impl Fn() + Clone + Send + 'static)) {
    let mut base: Option<Base> = None;
    // What is on the screen without being opened here, and what was looked into last.
    let (mut shown, mut looked): (Option<(PathBuf, bool, LeftOut)>, Option<(PathBuf, bool, LeftOut)>) = (None, None);
    let (parts, asked) = channel();
    let (teller, waker) = (tell.clone(), wake.clone());
    thread::spawn(move || find_all_parts(&asked, &teller, &waker));
    let mut waiting: Vec<Todo> = Vec::new();
    loop {
        if waiting.is_empty() {
            let Ok(next) = todo.recv() else { return };
            waiting.push(next);
        }
        waiting.extend(todo.try_iter());
        // Only the last way it should look matters.
        let last = waiting.iter().rposition(|todo| matches!(todo, Todo::Draw { .. } | Todo::Close));
        let mut at = 0;
        waiting.retain(|todo| {
            at += 1;
            matches!(todo, Todo::Find { .. } | Todo::Original { .. }) || Some(at - 1) == last
        });
        match waiting.remove(0) {
            Todo::Close => (base, shown, looked) = (None, None, None),
            Todo::Original { file, keep_rgb } => {
                let drawn = unless_it_breaks(|| {
                    let mut sheet = open(&file, keep_rgb, &(Vec::new(), Vec::new()))?;
                    paint_marks(&mut sheet);
                    Ok(Arc::new(Preview::new(sheet)))
                });
                let _ = tell.send(News::Original(file, drawn));
                wake();
            }
            Todo::Find { at: [x, y], cut } => {
                // It is only opened when it is needed.
                if base.is_none()
                    && let Some((file, keep_rgb, left_out)) = shown.take()
                    && let Ok(sheet) = unless_it_breaks(|| open(&file, keep_rgb, &left_out))
                {
                    base = Some(Base { file, keep_rgb, left_out, sheet });
                }
                let Some(Base { sheet, .. }) = &base else { continue };
                let colours: Vec<_> = sheet.pixels.par_iter().map(|&[c, m, y, k, _]| [c, m, y, k]).collect();
                let opacity: Vec<u8> = sheet.pixels.par_iter().map(|pixel| pixel[4]).collect();
                let Some(place) = pixel_at([sheet.width, sheet.height], [x, y]) else { continue };
                let found = edit::click_at(sheet.width, &colours, &opacity, |ink| sheet.seen(ink), &cut, place);
                let _ = tell.send(News::Found(found));
            }
            Todo::Draw { file, keep_rgb, edits, ready, parts: wanted } => {
                let key = (file.clone(), keep_rgb, left_out(&edits));
                let is_open = |base: &Base| (&base.file, base.keep_rgb, &base.left_out) == (&key.0, key.1, &key.2);
                let opened = !base.as_ref().is_some_and(is_open);
                let pixels = |preview: &Preview| preview.sheet().pixels.len();
                if opened && let Some(ready) = ready {
                    // As the main window has it.
                    base = None;
                    let count = pixels(&ready);
                    let _ = tell.send(News::Drawn(file.clone(), edits, Ok(ready)));
                    wake();
                    if wanted && image_file::is_pdf(&file) && looked.as_ref() != Some(&key) {
                        let _ = parts.send((file, keep_rgb, key.2.clone(), count));
                        looked = Some(key.clone());
                    }
                    shown = Some(key);
                    continue;
                }
                shown = None;
                if opened {
                    base = None;
                    match unless_it_breaks(|| open(&file, keep_rgb, &left_out(&edits))) {
                        Ok(sheet) => base = Some(Base { file: file.clone(), keep_rgb, left_out: left_out(&edits), sheet }),
                        Err(why) => {
                            let _ = tell.send(News::Drawn(file, edits, Err(why)));
                            wake();
                            continue;
                        }
                    }
                }
                let Some(base) = &base else { continue };
                let drawn = unless_it_breaks(|| {
                    let mut sheet = base.sheet.clone();
                    // What is taken away goes by the colours in the file, and what is left is
                    // shown in its new ones.
                    cut_sheet(&mut sheet, &edits, 1.0);
                    colour_pixels(&mut sheet, &edits);
                    paint_marks(&mut sheet);
                    Ok(Arc::new(Preview::new(sheet)))
                });
                let count = drawn.as_ref().map_or(0, |drawn| pixels(drawn));
                let _ = tell.send(News::Drawn(base.file.clone(), edits, drawn));
                wake();
                if wanted && image_file::is_pdf(&base.file) && looked.as_ref() != Some(&key) {
                    let _ = parts.send((base.file.clone(), keep_rgb, key.2.clone(), count));
                    looked = Some(key);
                }
            }
        }
        wake();
    }
}

/// Which pixel is at a place from 0 to 1 across and down.
fn pixel_at([wide, high]: [usize; 2], [x, y]: [f32; 2]) -> Option<usize> {
    let is_in = (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y);
    is_in.then(|| (y * high as f32) as usize * wide + (x * wide as f32) as usize)
}

// ------------------------------------------------------------------- editor

/// What is on the screen.
struct Open {
    edits: Edits,
    picture: Result<Picture, String>,
}

struct PdfParts {
    file: PathBuf,
    left_out: LeftOut,
    parts: Arc<Parts>,
    size: [usize; 2],
    /// Those that fill the page behind everything else, and shapes of the same colour
    /// further up, which go with it but leave a hole.
    background: Vec<usize>,
    holes: Vec<usize>,
}

pub struct Editor {
    pub kind: Kind,
    /// Whether Remove background starts with Also inside the artwork on. Kept from the last
    /// time it was changed.
    pub inside_too: bool,
    /// Something else is asking for an answer, so keys aren't for this.
    pub blocked: bool,
    todo: Sender<Todo>,
    news: Receiver<News>,
    tell: Sender<News>,
    ctx: egui::Context,
    /// The file that is worked on, and how it should become.
    file: Option<PathBuf>,
    draft: Edits,
    /// What the file had when the draft was taken from it, to notice a change from outside.
    known: Edits,
    /// What was left out, clicked and selected before, to go back to with Ctrl+Z.
    before: Vec<Step>,
    /// Files that are to be changed as soon as nothing is being saved.
    pending: BTreeMap<PathBuf, Edits>,
    asked: Option<(PathBuf, Edits, bool, bool)>,
    open: Option<Open>,
    /// The file with nothing taken away, once it is asked for by holding the key for the
    /// original, and whether it keeps RGB.
    original: Option<(PathBuf, Option<Result<Picture, String>>)>,
    keep_rgb: bool,
    parts: Option<PdfParts>,
    view: View,
    /// What is selected, from 0 to 1 across and down.
    outline: Vec<[f32; 2]>,
    /// Whether that is finished.
    closed: bool,
    /// What was selected before, while Shift was held for another one.
    more: Vec<Vec<[f32; 2]>>,
    /// Where the logos on the picture are, from 0 to 1, to select one with a click.
    logos: Option<(usize, Vec<[f32; 4]>)>,
    /// A handle of what is selected is being dragged: which one, the outline before, and
    /// where it was taken.
    handle: Option<(Handle, Vec<[f32; 2]>, [f32; 2])>,
    /// Inside of what is selected was clicked without moving it: the place.
    clicked_inside: Option<[f32; 2]>,
    /// A rectangle or line is being drawn.
    drawing: bool,
    /// Make a file of what is selected.
    separate: bool,
    /// How many files are being made.
    separating: usize,
    /// Files that were made of selections.
    pub made: Vec<PathBuf>,
    /// Those of them that are to have one of `sizes`.
    pub sized: Vec<(PathBuf, usize)>,
    /// Sizes a mail asked for, for logos that are all in the file on the screen, and
    /// whether a separated image has each already. One can be chosen for the next image.
    pub sizes: Vec<(String, bool)>,
    /// The size chosen for the next separated image, and the sizes it was chosen from.
    size_chosen: Option<usize>,
    sizes_were: Vec<(String, bool)>,
    pub message: Option<String>,
}

impl Editor {
    pub fn new(ctx: &egui::Context) -> Self {
        let ((todo, receiver), (tell, news)) = (channel(), channel());
        let (wake, teller) = (ctx.clone(), tell.clone());
        thread::spawn(move || work(&receiver, &teller, &move || wake.request_repaint()));
        Self {
            kind: Kind::Move,
            inside_too: false,
            blocked: false,
            todo,
            news,
            tell,
            ctx: ctx.clone(),
            file: None,
            draft: Edits::default(),
            before: Vec::new(),
            pending: BTreeMap::new(),
            known: Edits::default(),
            asked: None,
            open: None,
            original: None,
            keep_rgb: false,
            parts: None,
            view: WHOLE_SHEET,
            outline: Vec::new(),
            closed: false,
            more: Vec::new(),
            logos: None,
            handle: None,
            clicked_inside: None,
            drawing: false,
            separate: false,
            separating: 0,
            made: Vec::new(),
            sized: Vec::new(),
            sizes: Vec::new(),
            size_chosen: None,
            sizes_were: Vec::new(),
            message: None,
        }
    }

    pub fn is_on(&self) -> bool {
        self.kind != Kind::Move && self.file.is_some()
    }

    /// Goes on with this file, if one is on the screen. `done` tells that something else
    /// than the picture is used now, so that has to have the changes. Gives the files that
    /// are different from now on.
    /// `ready` is how the file looks in the main window, with the changes that were kept.
    pub fn work(&mut self, file: Option<&Path>, keep_rgb: bool, saving: bool, done: bool, ready: Option<Arc<Preview>>) -> Vec<PathBuf> {
        let file = file.filter(|_| self.kind != Kind::Move);
        if keep_rgb != self.keep_rgb {
            (self.keep_rgb, self.original) = (keep_rgb, None);
        }
        if file != self.file.as_deref() {
            self.keep_draft();
            self.file = file.map(Path::to_owned);
            self.draft = match file {
                Some(file) => self.pending.get(file).cloned().unwrap_or_else(|| edit::of(file)),
                None => Edits::default(),
            };
            self.known = file.map(edit::of).unwrap_or_default();
            if self.draft.cut.points.is_empty() {
                self.draft.cut.everywhere = self.inside_too;
            }
            (self.open, self.parts, self.asked, self.view, self.original) = (None, None, None, WHOLE_SHEET, None);
            self.before.clear();
            self.let_go();
            if file.is_none() {
                let _ = self.todo.send(Todo::Close);
            }
        } else if done || self.separate {
            self.keep_draft();
        }
        // Changed elsewhere, such as with the button on the sheet: that is what is worked on now.
        if let Some(file) = &self.file
            && !self.pending.contains_key(file)
        {
            let now = edit::of(file);
            if now != self.known {
                (self.draft, self.known) = (now.clone(), now);
                self.before.clear();
            }
        }
        self.take_news();
        if let Some(file) = &self.file {
            let parts = matches!(self.kind, Kind::Background | Kind::Object);
            let wanted = (file.clone(), tidy(&self.draft), keep_rgb, parts);
            if self.asked.as_ref() != Some(&wanted) {
                let (file, edits, keep_rgb, parts) = wanted.clone();
                // Images are looked at in their own pixels here.
                let ready = ready.filter(|_| image_file::is_pdf(&file) && edits == edit::of(&file));
                let _ = self.todo.send(Todo::Draw { file, keep_rgb, edits, ready, parts });
                self.asked = Some(wanted);
            }
        }
        if saving {
            return Vec::new();
        }
        let pending = std::mem::take(&mut self.pending);
        let changed = pending.into_iter().filter(|(file, edits)| edit::set(file, edits.clone())).map(|(file, _)| file).collect();
        if std::mem::take(&mut self.separate)
            && let Some(file) = self.file.clone()
        {
            let outlines = self.selected();
            self.let_go();
            self.separating += outlines.len();
            let sizes = self.sizes_for(outlines.len());
            let (tell, ctx) = (self.tell.clone(), self.ctx.clone());
            thread::spawn(move || {
                for (outline, size) in outlines.into_iter().zip(sizes) {
                    let _ = tell.send(News::Separated(unless_it_breaks(|| pieces::separate(&file, &outline)), size));
                    ctx.request_repaint();
                }
            });
        }
        changed
    }

    fn keep_draft(&mut self) {
        if let Some(file) = &self.file {
            let new = tidy(&self.draft);
            if new != edit::of(file) {
                self.known = new.clone();
                self.pending.insert(file.clone(), new);
            } else {
                self.pending.remove(file);
            }
        }
    }

    fn take_news(&mut self) {
        while let Ok(news) = self.news.try_recv() {
            let is_open = |file: &PathBuf| Some(file) == self.file.as_ref();
            match news {
                News::Drawn(file, edits, picture) if is_open(&file) => {
                    self.open = Some(Open { edits, picture: picture.map(Picture::new) });
                }
                News::Original(file, picture) if is_open(&file) => {
                    self.original = Some((file, Some(picture.map(Picture::new))));
                }
                News::Parts(file, left_out, parts, size) if is_open(&file) => {
                    let (mut background, holes) = parts.background(size);
                    background.extend(&holes);
                    self.parts = Some(PdfParts { file, left_out, parts, size, background, holes });
                }
                News::Found(Some(at)) if at < self.draft.cut.points.len() => {
                    self.remember();
                    self.draft.cut.points.remove(at);
                    if at < self.draft.cut.within.len() {
                        self.draft.cut.within.remove(at);
                    }
                }
                News::Separated(made, size) => {
                    self.separating -= 1;
                    match made {
                        Ok(file) => {
                            let size = size.and_then(|at| Some((at, self.sizes.get(at)?.0.clone())));
                            self.message = Some(match &size {
                                Some((_, name)) => format!("Added {} to the list, at {name}", file_name(&file)),
                                None => format!("Added {} to the list", file_name(&file)),
                            });
                            if let Some((at, _)) = size {
                                self.sized.push((file.clone(), at));
                            }
                            self.made.push(file);
                        }
                        Err(why) => self.message = Some(why),
                    }
                }
                _ => {}
            }
        }
    }

    /// The sizes from the mail for this many separated images: the one chosen for the
    /// first, then those not used yet.
    fn sizes_for(&self, count: usize) -> Vec<Option<usize>> {
        let Some(first) = self.size_chosen.filter(|at| *at < self.sizes.len()) else { return vec![None; count] };
        let unused = (0..self.sizes.len()).filter(|&at| at != first && !self.sizes[at].1);
        let mut all: Vec<Option<usize>> = std::iter::once(first).chain(unused).map(Some).collect();
        all.resize(count, Some(first));
        all.truncate(count);
        all
    }

    /// Keeps the size chosen for the next image right: when the sizes change, the first one
    /// that no image has yet is chosen.
    fn follow_sizes(&mut self) {
        if self.sizes != self.sizes_were {
            self.size_chosen = self.sizes.iter().position(|(_, used)| !used).or((!self.sizes.is_empty()).then_some(0));
            self.sizes_were = self.sizes.clone();
        }
    }

    /// The sizes from the mail, to choose the one the next separated image gets.
    fn size_choices(&mut self, ui: &mut Ui, height: f32) {
        self.follow_sizes();
        let mut clicked = None;
        for (at, (name, used)) in self.sizes.iter().enumerate() {
            let chosen = self.size_chosen == Some(at);
            let text = if *used && !chosen { RichText::new(name).weak() } else { RichText::new(name) };
            let about = match used {
                true => "An image from this file has this size from the mail already. Separate image gives the next one this size too, measured without the empty space around it",
                false => "Separate image gives the next image this size from the mail, measured without the empty space around it. Click again for none",
            };
            let response = ui
                .scope(|ui| {
                    if chosen {
                        let accent = Stroke::new(1.0, look(ui).accent);
                        let widgets = &mut ui.visuals_mut().widgets;
                        (widgets.inactive.bg_stroke, widgets.hovered.bg_stroke) = (accent, accent);
                    }
                    ui.add(Button::selectable(chosen, text).frame_when_inactive(true).min_size(vec2(0.0, height)))
                })
                .inner;
            if response.on_hover_text(about).clicked() {
                clicked = Some(at);
            }
        }
        if let Some(at) = clicked {
            self.size_chosen = if self.size_chosen == Some(at) { None } else { Some(at) };
        }
    }

    /// Everything that is selected: what was selected before with Shift, and the last one.
    fn selected(&self) -> Vec<Vec<[f32; 2]>> {
        let last = (!self.outline.is_empty()).then(|| self.outline.clone());
        self.more.iter().cloned().chain(last).collect()
    }

    /// Deletes what is selected, or all that isn't. Outside of more than one isn't clear,
    /// so then it is only for what is inside.
    fn erase(&mut self, outside: bool) {
        if self.closed && !(outside && !self.more.is_empty()) {
            self.remember();
            let all = self.selected();
            self.draft.erased.extend(all.into_iter().map(|outline| Erase { outline, outside }));
            self.let_go();
        }
    }

    /// What is selected gets no bleed.
    fn no_bleed(&mut self) {
        if self.closed {
            self.remember();
            let all = self.selected();
            self.draft.no_bleed.extend(all);
            self.let_go();
        }
    }

    /// Forgets what is selected.
    fn let_go(&mut self) {
        self.more.clear();
        self.start_again();
    }

    /// Starts a new selection. What was selected stays, with Shift.
    fn start_again(&mut self) {
        self.outline.clear();
        (self.closed, self.drawing, self.handle) = (false, false, None);
    }

    /// Before another selection: keeps the one there is if Shift is held.
    fn next_selection(&mut self, adding: bool) {
        if adding && self.closed {
            self.more.push(std::mem::take(&mut self.outline));
            self.start_again();
        } else if adding {
            self.start_again();
        } else {
            self.let_go();
        }
    }

    /// Selects the logo at this place on the picture, if there is one, with a little room
    /// around it. Gives false if there is none.
    fn pick_logo(&mut self, place: [f32; 2], preview: &Arc<Preview>) -> bool {
        let sheet = preview.sheet();
        let key = Arc::as_ptr(preview) as usize;
        if self.logos.as_ref().is_none_or(|(of, _)| *of != key) {
            let (w, h) = (sheet.width as f32, sheet.height as f32);
            let all = crate::worker::pieces_of(sheet).into_iter().map(|[a, b, c, d]| [a as f32 / w, b as f32 / h, c as f32 / w, d as f32 / h]);
            self.logos = Some((key, all.collect()));
        }
        let Some((_, logos)) = &self.logos else { return false };
        let [x, y] = place;
        let Some(&[a, b, c, d]) = logos.iter().find(|[a, b, c, d]| x >= *a && x <= *c && y >= *b && y <= *d) else { return false };
        // A few pixels of room, as wide across as down.
        let room = 6.0 / sheet.width.max(sheet.height) as f32;
        let (rx, ry) = (room * sheet.width.max(sheet.height) as f32 / sheet.width as f32, room * sheet.width.max(sheet.height) as f32 / sheet.height as f32);
        let [a, b, c, d] = [(a - rx).max(0.0), (b - ry).max(0.0), (c + rx).min(1.0), (d + ry).min(1.0)];
        self.outline = vec![[a, b], [c, b], [c, d], [a, d]];
        (self.closed, self.drawing) = (true, false);
        true
    }

    /// The handles of what is selected, and where each is on the sheet.
    fn handles(&self) -> Vec<(Handle, [f32; 2])> {
        if !self.closed || self.outline.is_empty() {
            return Vec::new();
        }
        let [left, top, right, bottom] = outline_box(&self.outline);
        let (mid_x, mid_y) = ((left + right) / 2.0, (top + bottom) / 2.0);
        let mut all = Vec::new();
        // The corners of a shape with few of them can be moved one by one.
        if self.kind == Kind::Corners && self.outline.len() <= 40 {
            all.extend(self.outline.iter().enumerate().map(|(at, &place)| (Handle::Corner(at), place)));
        }
        for (sx, x) in [(-1, left), (0, mid_x), (1, right)] {
            for (sy, y) in [(-1, top), (0, mid_y), (1, bottom)] {
                if (sx, sy) != (0, 0) {
                    all.push((Handle::Side(sx, sy), [x, y]));
                }
            }
        }
        all
    }

    /// Drags a handle of what is selected. Gives true if a handle is used.
    fn drag_handle(&mut self, place: [f32; 2], pressed: bool, down: bool, here: bool, far: &dyn Fn([f32; 2], [f32; 2]) -> f32) -> bool {
        if pressed && here {
            let found = self.handle_at(place, far, false);
            if let Some(handle) = found {
                self.remember_selection();
                self.handle = Some((handle, self.outline.clone(), place));
                return true;
            }
        }
        let Some((handle, before, from)) = self.handle.clone() else { return false };
        let moved = [place[0] - from[0], place[1] - from[1]];
        self.outline = match handle {
            Handle::Inside => before.iter().map(|&[x, y]| [x + moved[0], y + moved[1]]).collect(),
            Handle::Corner(at) => {
                let mut outline = before.clone();
                if let Some(corner) = outline.get_mut(at) {
                    *corner = [corner[0] + moved[0], corner[1] + moved[1]];
                }
                outline
            }
            Handle::Side(sx, sy) => {
                // Stretched from the other side, which stays where it is.
                let [left, top, right, bottom] = outline_box(&before);
                let stretch = |v: f32, low: f32, high: f32, side: i8, by: f32| {
                    let (new_low, new_high) = match side {
                        -1 => (low + by, high),
                        1 => (low, high + by),
                        _ => return v,
                    };
                    if high > low { new_low + (v - low) / (high - low) * (new_high - new_low) } else { v }
                };
                before.iter().map(|&[x, y]| [stretch(x, left, right, sx, moved[0]), stretch(y, top, bottom, sy, moved[1])]).collect()
            }
        };
        if !down {
            self.handle = None;
            // Hardly moved: a click, which selects the logo there.
            if handle == Handle::Inside && far(place, from) < 4.0 {
                self.outline = before;
                self.clicked_inside = Some(place);
                return true;
            }
            let kept = on_sheet_only(&self.outline);
            if kept.len() > 2 { self.outline = kept } else { self.outline = before }
        }
        true
    }

    /// The handle at a place, or the inside of what is selected. Shift always starts a new
    /// selection there.
    fn handle_at(&self, place: [f32; 2], far: &dyn Fn([f32; 2], [f32; 2]) -> f32, adding: bool) -> Option<Handle> {
        let found = self.handles().into_iter().filter(|&(_, at)| far(at, place) < 8.0).min_by(|a, b| far(a.1, place).total_cmp(&far(b.1, place)));
        let inside = self.closed && !adding && self.outline.len() > 2 && is_inside(&self.outline, place);
        found.map(|(handle, _)| handle).or(inside.then_some(Handle::Inside))
    }

    fn remember(&mut self) {
        let points = (self.draft.cut.points.clone(), self.draft.cut.within.clone());
        let edits = (left_out(&self.draft), points, self.draft.erased.clone(), self.draft.no_bleed.clone());
        self.before.push(Step::Edit(edits, self.chosen()));
    }

    /// What is selected now.
    fn chosen(&self) -> Chosen {
        Chosen { more: self.more.clone(), outline: self.outline.clone(), closed: self.closed }
    }

    /// Before the selection is changed, so that Ctrl+Z brings it back.
    fn remember_selection(&mut self) {
        let now = self.chosen();
        if !matches!(self.before.last(), Some(Step::Selection(last)) if *last == now) {
            self.before.push(Step::Selection(now));
        }
    }

    /// Forgets the step just remembered if nothing was changed after all.
    fn forget_same_selection(&mut self) {
        if !self.drawing && self.handle.is_none() && matches!(self.before.last(), Some(Step::Selection(last)) if *last == self.chosen()) {
            self.before.pop();
        }
    }

    fn undo(&mut self) {
        // A corner that is being placed goes first.
        if self.kind == Kind::Corners && !self.closed && !self.outline.is_empty() {
            self.outline.pop();
            return;
        }
        let chosen = match self.before.pop() {
            Some(Step::Edit(((hidden, holes), points, erased, no_bleed), chosen)) => {
                (self.draft.hidden, self.draft.holes, self.draft.erased) = (hidden, holes, erased);
                (self.draft.cut.points, self.draft.cut.within) = points;
                self.draft.no_bleed = no_bleed;
                chosen
            }
            Some(Step::Selection(chosen)) => chosen,
            None => return,
        };
        (self.more, self.outline, self.closed) = (chosen.more, chosen.outline, chosen.closed);
        (self.drawing, self.handle, self.clicked_inside) = (false, None, None);
    }

    fn can_undo(&self) -> bool {
        !self.before.is_empty()
    }

    /// Leaves out these parts, or makes holes where they are.
    fn hide(&mut self, parts: &[usize], holes: &[usize]) {
        self.remember();
        for (list, more) in [(&mut self.draft.hidden, parts), (&mut self.draft.holes, holes)] {
            list.extend(more);
            list.sort_unstable();
            list.dedup();
        }
    }

    /// Leaves out the background, and makes holes where it seemed to show.
    fn hide_background(&mut self) {
        if let Some(now) = self.parts_now() {
            let (all, holes) = (now.background.clone(), now.holes.clone());
            let below: Vec<usize> = all.into_iter().filter(|part| !holes.contains(part)).collect();
            self.hide(&below, &holes);
        }
    }

    /// Whether what is on the screen is still the old one.
    fn is_busy(&self) -> bool {
        let wanted = tidy(&self.draft);
        self.open.as_ref().is_none_or(|open| open.edits != wanted)
    }

    /// What the page is made of, as it is now.
    fn parts_now(&self) -> Option<&PdfParts> {
        self.parts.as_ref().filter(|parts| Some(&parts.file) == self.file.as_ref() && parts.left_out == left_out(&self.draft))
    }

    fn is_pdf(&self) -> bool {
        self.file.as_deref().is_some_and(image_file::is_pdf)
    }

    // --------------------------------------------------------------- screens

    /// The tools, for beside the picture. `file` is the one on the screen.
    pub fn bar(&mut self, ui: &mut Ui, file: Option<&Path>) {
        ui.spacing_mut().item_spacing = vec2(0.0, 4.0);
        for kind in Kind::ALL {
            if matches!(kind, Kind::Rectangle | Kind::Background) {
                ui.add_space(3.0);
                let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter().rect_filled(line.shrink2(vec2(5.0, 0.0)), 0.0, look(ui).line);
                ui.add_space(3.0);
            }
            let why = match (kind, file) {
                (Kind::Move, _) => None,
                (_, None) => Some("Add a file first"),
                (Kind::Object, Some(file)) if !image_file::is_pdf(file) => Some("Only for PDFs"),
                _ => None,
            };
            if tool_button(ui, kind, self.kind == kind, why).clicked() && self.kind != kind {
                // A selection stays for the background, which then only goes inside it.
                let keeps = |kind: Kind| kind.selects() || kind == Kind::Background;
                if !(keeps(kind) && keeps(self.kind) && self.closed) {
                    self.let_go();
                }
                self.kind = kind;
            }
        }
        if self.kind == Kind::Object && file.is_some_and(|file| !image_file::is_pdf(file)) {
            self.kind = Kind::Background;
        }
    }

    /// The buttons to zoom, for the header.
    pub fn view_buttons(&mut self, ui: &mut Ui) {
        let size = self.open.as_ref().and_then(|open| open.picture.as_ref().ok()).map(Picture::size);
        view_buttons(ui, &mut self.view, size);
    }

    pub fn title(&self) -> &'static str {
        self.kind.name()
    }

    /// What the tool does, and how.
    pub fn controls(&mut self, ui: &mut Ui) {
        ui.label(bold(self.kind.name(), 13.5));
        let text = |ui: &mut Ui, text: &str| {
            ui.add(Label::new(RichText::new(text).weak()).wrap());
        };
        scroll_controls(ui, |ui| {
            match self.kind {
                Kind::Move => {}
                Kind::Rectangle | Kind::Lasso | Kind::Corners => {
                    text(ui, match self.kind {
                        Kind::Rectangle => "Drag a rectangle around a part of the image.",
                        Kind::Lasso => "Draw a line around a part of the image.",
                        _ => "Click corner by corner around a part of the image. Click the first corner, double-click or press Enter to finish.",
                    });
                    ui.add_space(8.0);
                    text(ui, "Click a logo to select it. Hold Shift to select more than one.");
                    ui.add_space(8.0);
                    let on = self.closed && self.separating == 0;
                    let count = self.more.len() + 1;
                    let name = if count > 1 && self.closed { format!("Separate all {count}") } else { "Separate image".into() };
                    if wide_button(ui, on, &name) {
                        self.separate = true;
                    }
                    if !self.sizes.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new("Size from the mail").small().weak());
                        ui.horizontal_wrapped(|ui| self.size_choices(ui, 28.0));
                    }
                    ui.add_space(4.0);
                    ui.columns(2, |halves| {
                        for (half, (text, outside)) in halves.iter_mut().zip([("Delete outside", true), ("Delete inside", false)]) {
                            let button = Button::new(text).min_size(vec2(half.available_width(), 30.0));
                            if half.add_enabled(self.closed && !(outside && count > 1), button).clicked() {
                                self.erase(outside);
                            }
                        }
                    });
                    let about = "What is selected gets no bleed, like an alignment mark. The bleed of the logos around it goes under it";
                    let button = Button::new("No bleed here").min_size(vec2(ui.available_width(), 30.0));
                    if ui.add_enabled(self.closed, button).on_hover_text(about).clicked() {
                        self.no_bleed();
                    }
                    if !self.draft.no_bleed.is_empty() {
                        let count = self.draft.no_bleed.len();
                        let text = if count == 1 { "1 area without bleed".to_string() } else { format!("{count} areas without bleed") };
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(text).weak());
                            if ui.small_button("Bring bleed back").clicked() {
                                self.remember();
                                self.draft.no_bleed.clear();
                            }
                        });
                    }
                    if ui.add_enabled(!self.outline.is_empty(), Button::new("Clear selection")).clicked() {
                        self.remember_selection();
                        self.let_go();
                    }
                    ui.add_space(8.0);
                    text(ui, "The selected part becomes its own file, right below this one in the list, or what is outside or inside it is deleted. The file itself stays as it is.");
                    let count = self.draft.erased.len();
                    if count > 0 {
                        ui.add_space(6.0);
                        ui.label(if count == 1 { "1 part deleted".into() } else { format!("{count} parts deleted") });
                    }
                    self.undo_buttons(ui);
                }
                Kind::Background => self.background_controls(ui),
                Kind::Object => {
                    text(ui, "Click a shape, text or picture to leave it out. The PDF itself stays as it is.");
                    ui.add_space(10.0);
                    self.background_button(ui);
                    let count = self.draft.hidden.len() + self.draft.holes.len();
                    if count > 0 {
                        ui.add_space(6.0);
                        ui.label(if count == 1 { "1 object left out".into() } else { format!("{count} objects left out") });
                    }
                    self.undo_buttons(ui);
                }
            }
        });
    }

    /// Leaves out what fills the page of a PDF behind everything else.
    fn background_button(&mut self, ui: &mut Ui) {
        if !self.is_pdf() {
            return;
        }
        let found = self.parts_now().map(|now| now.background.clone());
        let on = found.as_ref().is_some_and(|found| !found.is_empty());
        if wide_button(ui, on, "Remove background layer") && on {
            self.hide_background();
        }
        let text = match found {
            None => "Looking for a background…",
            Some(_) if on => "This PDF has a background behind everything else.",
            Some(_) if self.draft.hidden.is_empty() && self.draft.holes.is_empty() => "This PDF has no background of its own.",
            Some(_) => "There is no other background behind the rest.",
        };
        ui.add(Label::new(RichText::new(text).weak()).wrap());
    }

    fn undo_buttons(&mut self, ui: &mut Ui) {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(self.can_undo(), Button::new("Undo")).on_hover_text("Or press Ctrl+Z").clicked() {
                self.undo();
            }
            let about = "Brings everything back that was taken out of this file";
            if ui.add_enabled(!self.draft.is_empty(), Button::new("Start over")).on_hover_text(about).clicked() {
                self.remember();
                (self.draft.hidden, self.draft.holes, self.draft.cut.points, self.draft.erased) = Default::default();
                self.draft.cut.within.clear();
                (self.draft.no_bleed, self.draft.no_marks) = Default::default();
            }
        });
    }

    fn background_controls(&mut self, ui: &mut Ui) {
        let say = |ui: &mut Ui, text: &str| {
            ui.add(Label::new(RichText::new(text).weak()).wrap());
        };
        say(ui, "Click the background in the image to make it see-through. Click there again to bring it back.");
        if self.closed {
            ui.add_space(4.0);
            let text = "Only inside what is selected, so other logos keep their background. Press Escape to use the whole image";
            ui.add(Label::new(RichText::new(text).color(look(ui).accent)).wrap());
        }
        ui.add_space(10.0);
        if self.is_pdf() {
            self.background_button(ui);
            ui.add_space(14.0);
        }
        let cut = &mut self.draft.cut;
        let row = |ui: &mut Ui, name: &str, about: &str, value: &mut f32, most: f32, unit: &str| {
            ui.horizontal(|ui| {
                ui.label(name).on_hover_text(about);
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(number(format!("{value:.0}{unit}")).color(look(ui).accent));
                });
            });
            let slider = Slider::new(value, 0.0..=most).step_by(1.0).show_value(false);
            let width = ui.available_width();
            let slider = slide(ui, slider, width).on_hover_text(about);
            slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, name));
            ui.add_space(4.0);
        };
        let about = "How different a colour may be to still count as background";
        row(ui, "Tolerance", about, &mut cut.tolerance, 100.0, " %");
        let inside = tick(ui, &mut cut.everywhere, "Also inside the artwork");
        if inside.on_hover_text("Takes that colour away everywhere, like in the holes of letters").changed() {
            self.inside_too = cut.everywhere;
        }
        ui.add_space(14.0);
        ui.label(bold("Edge", 13.5));
        ui.add_space(2.0);
        let mut repair = cut.repair as f32;
        let about = "Gives the edge the colour from this far inside the logo, so that nothing of the background is left \
                     around it. The logo keeps its size";
        row(ui, "Recolour edge", about, &mut repair, MOST_REPAIR as f32, " px");
        cut.repair = repair.round() as usize;
        let about = "Deletes this many pixels all around the outside of the logo, such as what was left of the \
                     background or of a white outline";
        row(ui, "Remove fringe", about, &mut cut.shave, MOST_SHAVE, " px");
        row(ui, "Smooth", "Rounds off a rough edge", &mut cut.smooth, MOST_SMOOTH, " px");
        row(ui, "Feather", "Lets the edge fade out", &mut cut.feather, MOST_FEATHER, " px");
        say(ui, "Recolour edge fills the edge with the colour from inside the logo, and it keeps its size. Remove fringe makes it smaller.");
        self.undo_buttons(ui);
    }

    /// The artwork, to select or click in.
    /// `hold` is the key or button that shows the file as it was, before anything was taken
    /// out of it.
    pub fn preview(&mut self, ui: &mut Ui, checkers: &mut Checkers, hold: Hold) {
        let (mut canvas, below) = Canvas::board(ui);
        let holding = matches!(self.kind, Kind::Background | Kind::Object) && canvas.held(ui, hold);
        if holding
            && let Some(file) = &self.file
            && self.original.as_ref().is_none_or(|(of, _)| of != file)
        {
            self.original = Some((file.clone(), None));
            let _ = self.todo.send(Todo::Original { file: file.clone(), keep_rgb: self.keep_rgb });
        }
        canvas.drags = false;
        let (busy, separating) = (self.is_busy(), self.separating > 0);
        status_line(ui, below, |ui| {
            let text = match self.kind {
                _ if separating => "Making the new file…",
                _ if busy => "Working…",
                Kind::Background => "Click the background. Scroll to zoom, hold Space and drag to move",
                Kind::Object => "Click what you want to leave out. Scroll to zoom, hold Space and drag to move",
                _ if self.closed && !self.more.is_empty() => "Press Enter to separate each of them, or Escape to clear them",
                _ if self.closed => "Enter separates it, Escape clears it. Drag inside it to move it, hold Shift to select more",
                Kind::Corners if !self.outline.is_empty() => "Click the first corner to finish, Backspace takes the last one away",
                _ => "Scroll to zoom, hold Space and drag to move",
            };
            if busy || separating {
                ui.add(egui::Spinner::new().size(14.0));
            }
            ui.add(Label::new(RichText::new(text).weak()).truncate());
        });
        self.take_keys(ui);
        let Some(open) = &mut self.open else { return };
        let picture = match &mut open.picture {
            Ok(picture) => picture,
            Err(why) => {
                let colour = warning_colour(ui);
                let place = canvas.space.shrink(60.0);
                let text = ui.painter().layout(why.clone(), egui::FontId::proportional(15.0), colour, place.width());
                ui.painter().galley(place.center() - text.size() / 2.0, text, colour);
                return;
            }
        };
        let sheet = picture.size();
        let spot = canvas.look(ui, &mut self.view, sheet, 32.0, true);
        canvas.marks(ui, spot, Rect::from_min_size(Pos2::ZERO, sheet), "");
        let painter = canvas.painter(ui, checkers, sheet, spot);
        let original = self.original.as_mut().and_then(|(_, picture)| picture.as_mut()).and_then(|picture| picture.as_mut().ok());
        match original.filter(|original| holding && original.size() == sheet) {
            Some(original) => original.draw(&painter, spot.centre, spot.middle, spot.zoom),
            None => picture.draw(&painter, spot.centre, spot.middle, spot.zoom),
        }

        let scale = ui.ctx().pixels_per_point();
        let on_sheet = |pointer: Pos2| {
            let place = spot.on_sheet(pointer, scale) / sheet;
            [place.x, place.y]
        };
        let moving = canvas.is_moving(ui);
        let size = sheet * spot.zoom / scale;
        let mut badge = None;
        let mut over = match moving {
            true => CursorIcon::Grab,
            false if self.kind == Kind::Object => CursorIcon::PointingHand,
            false => CursorIcon::Crosshair,
        };
        if self.kind.selects() {
            let adding = ui.input(|i| i.modifiers.shift);
            if !moving
                && let Some(place) = self.select(ui, &canvas, &on_sheet, size)
                && let Some(Ok(picture)) = self.open.as_ref().map(|open| &open.picture)
            {
                let preview = picture.preview();
                if !self.pick_logo(place, &preview) && !self.more.is_empty() && self.outline.is_empty() {
                    // A click beside them keeps those that were selected.
                    let last = self.more.pop().unwrap_or_default();
                    (self.outline, self.closed) = (last, true);
                }
            }
            if !ui.input(|i| i.pointer.any_down()) {
                self.forget_same_selection();
            }
            self.draw_outline(ui, &canvas, &spot, sheet);
            if adding && !moving {
                self.guide_lines(ui, &canvas, &spot, sheet);
            }
            // What pressing here would do.
            let far = |[a, b]: [f32; 2], [c, d]: [f32; 2]| (vec2(a - c, b - d) * size).length();
            let pointer = canvas.response.hover_pos().filter(|_| !moving);
            let held = self.handle.as_ref().map(|(handle, ..)| *handle);
            let under = held.or_else(|| pointer.and_then(|pointer| self.handle_at(on_sheet(pointer), &far, adding)));
            if let Some(handle) = under.filter(|_| !self.drawing) {
                over = handle.cursor();
            } else if adding && !moving && !self.drawing {
                badge = Some(Badge::Add);
            } else if self.kind == Kind::Corners && !self.closed && self.outline.len() > 2
                && let Some(pointer) = pointer
                && far(self.outline[0], on_sheet(pointer)) < 9.0
            {
                badge = Some(Badge::Close);
            }
        } else {
            let over = canvas.response.hover_pos().filter(|_| !moving).map(on_sheet);
            self.point(ui, &canvas, &spot, sheet, over);
            if self.kind == Kind::Background && self.closed {
                // What the background is taken away inside.
                let scale = ui.ctx().pixels_per_point();
                let painter = ui.painter().with_clip_rect(canvas.space);
                for area in self.selected() {
                    let mut points: Vec<Pos2> = area.iter().map(|&[x, y]| spot.in_window(vec2(x, y) * sheet, scale)).collect();
                    points.extend(points.first().copied());
                    painter.add(Shape::line(points.clone(), Stroke::new(1.5, Color32::WHITE)));
                    painter.extend(Shape::dashed_line(&points, Stroke::new(1.5, Color32::BLACK), 5.0, 5.0));
                }
            }
            if self.kind == Kind::Background && !moving {
                badge = Some(Badge::Wand);
            }
        }
        canvas.show_cursor(over);
        if let Some(badge) = badge
            && let Some(pointer) = canvas.response.hover_pos()
        {
            badge.draw(ui, pointer);
        }
    }

    /// Lines from the sides of the rectangle being drawn across the whole picture, or through
    /// the pointer before that, to line it up with something.
    fn guide_lines(&self, ui: &Ui, canvas: &Canvas, spot: &Spot, sheet: Vec2) {
        let scale = ui.ctx().pixels_per_point();
        let painter = ui.painter().with_clip_rect(canvas.space);
        let space = canvas.space;
        let (mut across, mut down) = (Vec::new(), Vec::new());
        if self.drawing && self.kind == Kind::Rectangle && !self.outline.is_empty() {
            let [left, top, right, bottom] = outline_box(&self.outline);
            let a = spot.in_window(vec2(left, top) * sheet, scale);
            let b = spot.in_window(vec2(right, bottom) * sheet, scale);
            (across, down) = (vec![a.y, b.y], vec![a.x, b.x]);
        } else if !self.drawing
            && let Some(pointer) = canvas.response.hover_pos()
        {
            (across, down) = (vec![pointer.y], vec![pointer.x]);
        }
        let accent = look(ui).accent;
        for y in across {
            let line = [egui::pos2(space.left(), y), egui::pos2(space.right(), y)];
            painter.extend(Shape::dashed_line(&line, Stroke::new(1.0, accent), 6.0, 4.0));
        }
        for x in down {
            let line = [egui::pos2(x, space.top()), egui::pos2(x, space.bottom())];
            painter.extend(Shape::dashed_line(&line, Stroke::new(1.0, accent), 6.0, 4.0));
        }
    }

    fn take_keys(&mut self, ui: &Ui) {
        if ui.ctx().text_edit_focused() || self.blocked {
            return;
        }
        let pressed = |key| ui.input(|i| i.key_pressed(key));
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Z)) {
            self.undo();
        }
        if pressed(Key::Escape) {
            if self.outline.is_empty() && self.more.is_empty() {
                self.kind = Kind::Move;
            } else {
                self.remember_selection();
                self.let_go();
            }
        }
        if pressed(Key::Enter) && self.kind.selects() {
            if self.closed {
                self.separate = self.separating == 0;
            } else if self.kind == Kind::Corners {
                self.finish();
            }
        }
        if pressed(Key::Delete) && self.kind.selects() && self.closed {
            // Delete is for what is inside, as in other programs.
            self.erase(false);
        } else if (pressed(Key::Backspace) || pressed(Key::Delete)) && self.kind.selects() {
            if self.closed {
                self.remember_selection();
                self.let_go();
            } else if self.kind == Kind::Corners {
                let _ = self.outline.pop();
            }
        }
    }

    /// Closes what was drawn, if there is anything inside, and only keeps what is on the sheet.
    fn finish(&mut self) {
        self.outline = on_sheet_only(&self.outline);
        (self.closed, self.drawing) = (self.outline.len() > 2, false);
        if !self.closed {
            self.outline.clear();
        }
    }

    /// Draws the outline with the mouse. `size` is that of the sheet in the window. Gives
    /// the place of a click, which selects the logo there.
    fn select(&mut self, ui: &Ui, canvas: &Canvas, on_sheet: &impl Fn(Pos2) -> [f32; 2], size: Vec2) -> Option<[f32; 2]> {
        let here = canvas.response.contains_pointer();
        let adding = ui.input(|i| i.modifiers.shift);
        let (pointer, pressed, down, twice) = ui.input(|i| {
            let button = PointerButton::Primary;
            let down = i.pointer.button_down(button);
            (i.pointer.interact_pos(), i.pointer.button_pressed(button), down, i.pointer.button_double_clicked(button))
        });
        let pointer = pointer?;
        let place = on_sheet(pointer);
        // How far apart two places are in the window.
        let far = |[a, b]: [f32; 2], [c, d]: [f32; 2]| (vec2(a - c, b - d) * size).length();
        // With Shift a new one is started, also inside the one there is.
        let grabs = !adding || self.handle.is_some();
        if self.closed && grabs && self.drag_handle(place, pressed, down, here, &far) {
            // A click inside is like one anywhere else: it selects the logo there, or nothing.
            let clicked = self.clicked_inside.take();
            if clicked.is_some() {
                self.let_go();
            }
            return clicked;
        }
        if self.kind == Kind::Corners {
            if here && twice && self.outline.len() > 2 {
                self.finish();
                return None;
            }
            if !here || !pressed {
                return None;
            }
            if self.closed {
                self.remember_selection();
                self.next_selection(adding);
            }
            match self.outline.first() {
                Some(&first) if self.outline.len() > 2 && far(first, place) < 9.0 => self.finish(),
                _ if self.outline.last().is_some_and(|&last| far(last, place) < 3.0) => {}
                _ => self.outline.push(place),
            }
            return None;
        }
        if here && pressed {
            self.remember_selection();
            self.next_selection(adding);
            (self.outline, self.drawing) = (vec![place], true);
        }
        if !self.drawing {
            return None;
        }
        let start = self.outline[0];
        if self.kind == Kind::Rectangle {
            // It may go past the sheet while it is drawn.
            let [[a, b], [c, d]] = [start, place];
            self.outline = vec![[a, b], [c, b], [c, d], [a, d]];
        } else if self.outline.last().is_some_and(|&last| far(last, place) > 2.0) {
            self.outline.push(place);
        }
        if !down {
            let wide = |at: usize| {
                let all = self.outline.iter().map(|place| place[at] * size[at]);
                all.clone().fold(f32::MIN, f32::max) - all.fold(f32::MAX, f32::min)
            };
            // Only a click, or nearly: that picks the logo there.
            if wide(0) < 5.0 || wide(1) < 5.0 {
                self.outline.clear();
                (self.drawing, self.closed) = (false, false);
                return Some(start);
            }
            self.finish();
        }
        None
    }

    fn draw_outline(&mut self, ui: &Ui, canvas: &Canvas, spot: &Spot, sheet: Vec2) {
        let scale = ui.ctx().pixels_per_point();
        let mut line: Vec<Pos2> =
            self.outline.iter().map(|&[x, y]| spot.in_window(vec2(x, y) * sheet, scale)).collect();
        // The areas without bleed, thin.
        for area in &self.draft.no_bleed {
            let mut points: Vec<Pos2> = area.iter().map(|&[x, y]| spot.in_window(vec2(x, y) * sheet, scale)).collect();
            points.extend(points.first().copied());
            ui.painter().with_clip_rect(canvas.space).extend(Shape::dashed_line(&points, Stroke::new(1.0, look(ui).accent), 3.0, 3.0));
        }
        // Those selected before, with Shift.
        for area in &self.more {
            let mut points: Vec<Pos2> = area.iter().map(|&[x, y]| spot.in_window(vec2(x, y) * sheet, scale)).collect();
            points.extend(points.first().copied());
            let painter = ui.painter().with_clip_rect(canvas.space);
            painter.add(Shape::line(points.clone(), Stroke::new(1.5, Color32::WHITE)));
            painter.extend(Shape::dashed_line(&points, Stroke::new(1.5, Color32::BLACK), 5.0, 5.0));
        }
        let Some(&first) = line.first() else { return };
        // While it is drawn it can be seen past the sheet, all over the window.
        let painter = match self.closed {
            true => ui.painter().with_clip_rect(canvas.space),
            false => ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("selection"))),
        };
        let accent = look(ui).accent;
        if self.closed || self.kind == Kind::Rectangle {
            line.push(first);
        } else if self.kind == Kind::Corners {
            line.extend(canvas.response.hover_pos());
        }
        // Can be seen on any colour.
        painter.add(Shape::line(line.clone(), Stroke::new(1.5, Color32::WHITE)));
        painter.extend(Shape::dashed_line(&line, Stroke::new(1.5, Color32::BLACK), 5.0, 5.0));
        if self.kind == Kind::Corners && !self.closed {
            for (at, &[x, y]) in self.outline.iter().enumerate() {
                let corner = Rect::from_center_size(spot.in_window(vec2(x, y) * sheet, scale), Vec2::splat(if at == 0 { 9.0 } else { 6.0 }));
                painter.rect(corner, 0.0, accent, Stroke::new(1.0, Color32::BLACK), StrokeKind::Outside);
            }
        }
        if !self.closed {
            return;
        }
        // The handles to change it with.
        for (handle, [x, y]) in self.handles() {
            let middle = spot.in_window(vec2(x, y) * sheet, scale);
            let size = if matches!(handle, Handle::Corner(_)) { 7.0 } else { 9.0 };
            painter.rect(Rect::from_center_size(middle, Vec2::splat(size)), 0.0, Color32::WHITE, Stroke::new(1.0, Color32::BLACK), StrokeKind::Outside);
        }
        let count = self.more.len() + 1;
        let (separate, erase, clear) = canvas.bar(ui, |ui| {
            ui.horizontal(|ui| {
                let free = self.separating == 0;
                let text = if count > 1 { format!("Separate all {count}") } else { "Separate image".into() };
                let about = if count > 1 { "Each becomes its own file" } else { "Makes a file of what is selected. Hold Shift to select more" };
                ui.spacing_mut().item_spacing.x = 6.0;
                let separate = ui.add_enabled(free, primary(ui, &text).min_size(vec2(110.0, 34.0))).on_hover_text(about).clicked();
                // The sizes from the mail, beside it, for the image it makes.
                if !self.sizes.is_empty() {
                    self.size_choices(ui, 34.0);
                    ui.add_space(6.0);
                }
                let mut erase = None;
                for (text, outside) in [("Delete outside", true), ("Delete inside", false)] {
                    let button = ui.add_enabled(!(outside && count > 1), Button::new(text).min_size(vec2(0.0, 34.0)));
                    let button = if outside { button } else { button.on_hover_text("Or press Delete") };
                    if button.clicked() {
                        erase = Some(Some(outside));
                    }
                }
                let about = "What is selected gets no bleed, like an alignment mark";
                if ui.add(Button::new("No bleed here").min_size(vec2(0.0, 34.0))).on_hover_text(about).clicked() {
                    erase = Some(None);
                }
                (separate, erase, ui.add(Button::new("Clear").min_size(vec2(0.0, 34.0))).clicked())
            })
            .inner
        });
        self.separate |= separate;
        match erase {
            Some(Some(outside)) => self.erase(outside),
            Some(None) => self.no_bleed(),
            None => {}
        }
        if clear {
            self.remember_selection();
            self.let_go();
        }
    }

    /// Takes away what is clicked.
    fn point(&mut self, ui: &Ui, canvas: &Canvas, spot: &Spot, sheet: Vec2, over: Option<[f32; 2]>) {
        let clicked = canvas.response.clicked_by(PointerButton::Primary);
        let Some(over) = over else { return };
        let part = self.parts_now().and_then(|now| {
            let part = now.parts.at[pixel_at(now.size, over)?];
            let part = now.parts.list.iter().find(|one| part != NO_PART && one.number == part as usize)?;
            Some((*part, now.size, now.background.contains(&part.number)))
        });
        if self.kind == Kind::Object {
            let Some((part, size, _)) = part else { return };
            let place = |x: usize, y: usize| {
                let place = vec2(x as f32 / size[0] as f32, y as f32 / size[1] as f32) * sheet;
                spot.in_window(place, ui.ctx().pixels_per_point())
            };
            let [left, top, right, bottom] = part.area;
            let area = Rect::from_min_max(place(left, top), place(right, bottom)).expand(1.0);
            let painter = ui.painter().with_clip_rect(canvas.space);
            painter.rect_stroke(area, 0.0, Stroke::new(3.0, Color32::BLACK.gamma_multiply(0.5)), StrokeKind::Outside);
            painter.rect_stroke(area, 0.0, Stroke::new(2.0, look(ui).accent), StrokeKind::Outside);
            if clicked {
                self.hide(&[part.number], &[]);
            }
            return;
        }
        if !clicked || self.is_busy() {
            return;
        }
        // A background that is an object of its own goes as a whole.
        if part.is_some_and(|(.., is_background)| is_background) {
            return self.hide_background();
        }
        let Some(Open { picture: Ok(picture), .. }) = &self.open else { return };
        let preview = picture.preview();
        let shown = preview.sheet();
        let Some(at) = pixel_at([shown.width, shown.height], over) else { return };
        if shown.pixels[at][4] > 0 {
            self.remember();
            // Only inside what is selected, so that other logos keep their background.
            let within = if self.closed { self.selected() } else { Vec::new() };
            let cut = &mut self.draft.cut;
            cut.within.resize(cut.points.len(), Vec::new());
            cut.points.push(over);
            cut.within.push(within);
        } else if !self.draft.cut.points.is_empty() {
            let _ = self.todo.send(Todo::Find { at: over, cut: self.draft.cut.clone() });
        }
    }
}

/// A small sign beside the pointer, for what a click does.
#[derive(Clone, Copy)]
pub enum Badge {
    /// Adds another selection, with Shift.
    Add,
    /// Finishes the shape at its first corner.
    Close,
    /// Takes the background away.
    Wand,
}

impl Badge {
    pub fn draw(self, ui: &Ui, pointer: Pos2) {
        let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("cursor badge")));
        let middle = pointer + vec2(14.0, 14.0);
        painter.circle(middle, 7.0, Color32::WHITE, Stroke::new(1.0, Color32::BLACK));
        let line = Stroke::new(1.6, Color32::BLACK);
        match self {
            Self::Add => {
                painter.line_segment([middle - vec2(4.0, 0.0), middle + vec2(4.0, 0.0)], line);
                painter.line_segment([middle - vec2(0.0, 4.0), middle + vec2(0.0, 4.0)], line);
            }
            Self::Close => {
                painter.circle_stroke(middle, 3.0, line);
            }
            Self::Wand => {
                painter.line_segment([middle + vec2(-3.5, 3.5), middle + vec2(2.0, -2.0)], line);
                painter.circle_filled(middle + vec2(3.0, -3.0), 1.6, Color32::BLACK);
            }
        }
    }
}

/// What can be dragged to change what is selected.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Handle {
    /// One corner of a shape drawn corner by corner.
    Corner(usize),
    /// A side or corner of the box around it: -1, 0 or 1 across and down.
    Side(i8, i8),
    /// Inside of it, which moves all of it.
    Inside,
}

impl Handle {
    fn cursor(self) -> CursorIcon {
        match self {
            Handle::Corner(_) | Handle::Inside => CursorIcon::Move,
            Handle::Side(0, _) => CursorIcon::ResizeVertical,
            Handle::Side(_, 0) => CursorIcon::ResizeHorizontal,
            Handle::Side(x, y) if x == y => CursorIcon::ResizeNwSe,
            Handle::Side(..) => CursorIcon::ResizeNeSw,
        }
    }
}

/// What is selected: those kept with Shift, the last one, and whether that is finished.
#[derive(Clone, Debug, PartialEq)]
struct Chosen {
    more: Vec<Vec<[f32; 2]>>,
    outline: Vec<[f32; 2]>,
    closed: bool,
}

/// One step that Ctrl+Z takes back.
enum Step {
    /// What was left out, the clicks on the background, what was deleted, the areas without
    /// bleed, and what was selected.
    Edit((LeftOut, (Vec<[f32; 2]>, Vec<Vec<Vec<[f32; 2]>>>), Vec<Erase>, Vec<Vec<[f32; 2]>>), Chosen),
    Selection(Chosen),
}

/// Whether a place is inside an outline.
fn is_inside(outline: &[[f32; 2]], [x, y]: [f32; 2]) -> bool {
    let mut inside = false;
    for (i, &[ax, ay]) in outline.iter().enumerate() {
        let [bx, by] = outline[(i + outline.len() - 1) % outline.len()];
        if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
            inside = !inside;
        }
    }
    inside
}

/// Left, top, right and bottom of an outline.
fn outline_box(outline: &[[f32; 2]]) -> [f32; 4] {
    outline.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |[l, t, r, b], &[x, y]| [l.min(x), t.min(y), r.max(x), b.max(y)])
}

/// The part of an outline that is on the sheet, from 0 to 1 across and down.
fn on_sheet_only(outline: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut kept = outline.to_vec();
    // One side of the sheet after the other.
    for (at, edge, keeps_less) in [(0, 0.0, false), (0, 1.0, true), (1, 0.0, false), (1, 1.0, true)] {
        let is_in = |place: [f32; 2]| if keeps_less { place[at] <= edge } else { place[at] >= edge };
        let all = std::mem::take(&mut kept);
        for (i, &here) in all.iter().enumerate() {
            let before = all[(i + all.len() - 1) % all.len()];
            if is_in(here) != is_in(before) {
                let how = (edge - before[at]) / (here[at] - before[at]);
                let mut cross = [before[0] + how * (here[0] - before[0]), before[1] + how * (here[1] - before[1])];
                cross[at] = edge;
                kept.push(cross);
            }
            if is_in(here) {
                kept.push(here);
            }
        }
    }
    kept
}

/// Without settings that do nothing.
fn tidy(edits: &Edits) -> Edits {
    if edits.cut.points.is_empty() { Edits { cut: Cut::default(), ..edits.clone() } } else { edits.clone() }
}

/// Across all the room there is, with the text in the middle.
fn wide_button(ui: &mut Ui, on: bool, text: &str) -> bool {
    let size = [ui.available_width(), 38.0];
    let button = primary(ui, text);
    ui.add_enabled_ui(on, |ui| ui.add_sized(size, button)).inner.clicked()
}

/// A button in the tool bar that isn't a tool: a square with an icon.
pub fn bar_button(ui: &mut Ui, on: bool, name: &str, about: &str, icon: impl FnOnce(&Ui, Pos2, Color32)) -> Response {
    let size = Vec2::splat(ui.available_width());
    let (place, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    let look = look(ui);
    let bright = response.hovered() || response.has_focus();
    let ink = if on { look.accent } else if bright { look.ink } else { look.soft };
    if on || bright {
        let edge = Stroke::new(1.0, if on { look.accent } else { look.edge });
        ui.painter().rect(place, 2.0, if on { look.row } else { Color32::TRANSPARENT }, edge, StrokeKind::Inside);
    }
    icon(ui, place.center(), ink);
    response.on_hover_ui(|ui| {
        ui.label(name);
        ui.label(RichText::new(about).weak());
    })
}

/// One of the tools. `why` tells why it can't be used now.
fn tool_button(ui: &mut Ui, kind: Kind, on: bool, why: Option<&str>) -> Response {
    let size = Vec2::splat(ui.available_width());
    let (place, response) = ui.allocate_exact_size(size, if why.is_none() { Sense::click() } else { Sense::hover() });
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, why.is_none(), on, kind.name()));
    let look = look(ui);
    let bright = why.is_none() && (response.hovered() || response.has_focus());
    let ink = match () {
        () if why.is_some() => look.soft.gamma_multiply(0.4),
        () if on => look.accent,
        () if bright => look.ink,
        () => look.soft,
    };
    if on || bright {
        let edge = Stroke::new(1.0, if on { look.accent } else { look.edge });
        ui.painter().rect(place, 2.0, if on { look.row } else { Color32::TRANSPARENT }, edge, StrokeKind::Inside);
    }
    icon(ui, kind, place.center(), ink);
    response.on_hover_ui(|ui| {
        ui.label(kind.name());
        ui.label(RichText::new(why.unwrap_or(kind.about())).weak());
    })
}

/// A button with the lasso's picture, framed in the accent colour while it is on.
pub fn lasso_button(ui: &mut Ui, on: bool) -> Response {
    let response = crate::look::choice_sized(ui, "", on, vec2(34.0, 26.0));
    let look = look(ui);
    let ink = if on { look.accent } else if response.hovered() { look.ink } else { look.soft };
    icon(ui, Kind::Lasso, response.rect.center() + vec2(0.0, -1.0), ink);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, "Lasso"));
    response
}

fn icon(ui: &Ui, kind: Kind, middle: Pos2, ink: Color32) {
    let line = Stroke::new(1.5, ink);
    let at = |x: f32, y: f32| middle + vec2(x, y);
    let draw = |points: &[(f32, f32)]| {
        ui.painter().add(Shape::line(points.iter().map(|&(x, y)| at(x, y)).collect(), line));
    };
    match kind {
        Kind::Move => {
            for (x, y) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                draw(&[(0.0, 0.0), (8.0 * x, 8.0 * y)]);
                draw(&[(5.5 * x + 2.5 * y, 5.5 * y + 2.5 * x), (8.0 * x, 8.0 * y), (5.5 * x - 2.5 * y, 5.5 * y - 2.5 * x)]);
            }
        }
        Kind::Rectangle => {
            let corners = [at(-8.0, -6.5), at(8.0, -6.5), at(8.0, 6.5), at(-8.0, 6.5), at(-8.0, -6.5)];
            ui.painter().extend(Shape::dashed_line(&corners, line, 3.5, 2.3));
        }
        Kind::Lasso => {
            let round = (0..=24).map(|i| {
                let turn = i as f32 / 24.0 * std::f32::consts::TAU + 2.2;
                at(8.0 * turn.cos(), -2.0 + 5.5 * turn.sin())
            });
            ui.painter().add(Shape::line(round.collect(), line));
            draw(&[(-4.7, 2.4), (-3.0, 4.2), (-4.6, 6.2), (-3.4, 8.4)]);
        }
        Kind::Corners => {
            draw(&[(-3.5, 5.5), (-8.0, -3.0), (0.0, -7.0), (3.0, -2.0), (8.0, -5.0), (6.0, 4.0), (-3.5, 5.5), (-5.0, 8.5)]);
        }
        Kind::Background => {
            draw(&[(-7.5, 7.5), (2.0, -2.0)]);
            for (x, y, long) in [(4.5, -4.5, 3.8), (-3.5, -5.5, 2.2), (6.0, 4.5, 2.2)] {
                draw(&[(x - long, y), (x + long, y)]);
                draw(&[(x, y - long), (x, y + long)]);
            }
        }
        Kind::Object => {
            draw(&[(0.5, 5.0), (-7.5, 5.0), (-7.5, -7.0), (5.0, -7.0), (5.0, -0.5)]);
            draw(&[(2.5, 2.5), (8.0, 8.0)]);
            draw(&[(8.0, 2.5), (2.5, 8.0)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn each_image_gets_the_next_size_from_the_mail() {
        let mut editor = Editor::new(&egui::Context::default());
        let sizes = |used: [bool; 3]| ["10 cm wide", "20 cm wide", "5 cm tall"].into_iter().zip(used).map(|(name, used)| (name.to_owned(), used)).collect::<Vec<_>>();
        editor.sizes = sizes([false; 3]);
        editor.follow_sizes();
        assert_eq!(editor.sizes_for(1), [Some(0)]);
        // Once the first is used, the next one that isn't is chosen.
        editor.sizes = sizes([true, false, false]);
        editor.follow_sizes();
        assert_eq!(editor.sizes_for(1), [Some(1)]);
        // More at once get the ones left, and then the chosen one again.
        assert_eq!(editor.sizes_for(3), [Some(1), Some(2), Some(1)]);
        // All used: the first, and none when it is clicked away.
        editor.sizes = sizes([true; 3]);
        editor.follow_sizes();
        assert_eq!(editor.sizes_for(1), [Some(0)]);
        editor.size_chosen = None;
        assert_eq!(editor.sizes_for(2), [None, None]);
        editor.sizes.clear();
        editor.follow_sizes();
        assert_eq!(editor.sizes_for(1), [None]);
    }

    #[test]
    fn several_selections_are_worked_on_together() {
        let mut editor = Editor::new(&egui::Context::default());
        editor.kind = Kind::Rectangle;
        let square = |at: f32| vec![[at, 0.1], [at + 0.2, 0.1], [at + 0.2, 0.3], [at, 0.3]];
        (editor.outline, editor.closed) = (square(0.1), true);
        // Shift keeps it, and a new one is started.
        editor.next_selection(true);
        assert!(!editor.closed && editor.outline.is_empty() && editor.more == [square(0.1)]);
        (editor.outline, editor.closed) = (square(0.5), true);
        assert_eq!(editor.selected(), [square(0.1), square(0.5)]);
        // Outside of both isn't clear, inside is.
        editor.erase(true);
        assert!(editor.draft.erased.is_empty() && editor.closed);
        editor.erase(false);
        assert_eq!(editor.draft.erased.len(), 2);
        assert!(editor.more.is_empty() && !editor.closed);
        // Without Shift the one before goes.
        (editor.outline, editor.closed) = (square(0.1), true);
        editor.next_selection(false);
        assert!(editor.selected().is_empty() && editor.more.is_empty());
    }

    #[test]
    fn a_selection_can_be_changed_by_its_handles() {
        let mut editor = Editor::new(&egui::Context::default());
        editor.kind = Kind::Rectangle;
        (editor.outline, editor.closed) = (vec![[0.2, 0.2], [0.6, 0.2], [0.6, 0.6], [0.2, 0.6]], true);
        // 1000 points across, so 0.01 is 10 points.
        let far = |[a, b]: [f32; 2], [c, d]: [f32; 2]| (vec2(a - c, b - d) * 1000.0).length();
        // The right side is dragged further right, and the left one stays.
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.001);
        // Taken a little beside the handle, which still counts.
        assert!(editor.drag_handle([0.603, 0.4], true, true, true, &far));
        assert!(editor.drag_handle([0.803, 0.45], false, false, true, &far));
        assert!(near(outline_box(&editor.outline), [0.2, 0.2, 0.8, 0.6]), "{:?}", editor.outline);
        assert!(editor.closed && editor.handle.is_none());
        // Away from the handles and outside it is not one of them, and past the sheet it is cut off.
        assert!(!editor.drag_handle([0.9, 0.9], true, true, true, &far));
        assert!(editor.drag_handle([0.2, 0.2], true, true, true, &far));
        assert!(editor.drag_handle([-0.3, 0.1], false, false, true, &far));
        assert!(near(outline_box(&editor.outline), [0.0, 0.1, 0.8, 0.6]), "{:?}", editor.outline);
        // Inside, it is moved as a whole.
        assert!(editor.drag_handle([0.5, 0.4], true, true, true, &far));
        assert!(editor.drag_handle([0.55, 0.45], false, false, true, &far));
        assert!(near(outline_box(&editor.outline), [0.05, 0.15, 0.85, 0.65]), "{:?}", editor.outline);
        // Ctrl+Z puts it back, one step at a time.
        editor.undo();
        assert!(near(outline_box(&editor.outline), [0.0, 0.1, 0.8, 0.6]));
        editor.undo();
        assert!(near(outline_box(&editor.outline), [0.2, 0.2, 0.8, 0.6]));
        // A click inside without moving is a click.
        assert!(editor.drag_handle([0.5, 0.4], true, true, true, &far));
        assert!(editor.drag_handle([0.5, 0.401], false, false, true, &far));
        assert_eq!(editor.clicked_inside.take(), Some([0.5, 0.401]));
        // A shape drawn corner by corner has its corners as well.
        editor.kind = Kind::Corners;
        editor.outline = vec![[0.2, 0.2], [0.6, 0.3], [0.4, 0.6]];
        assert!(editor.drag_handle([0.4, 0.6], true, true, true, &far));
        assert!(editor.drag_handle([0.4, 0.7], false, false, true, &far));
        assert!(near(outline_box(&editor.outline), [0.2, 0.2, 0.6, 0.7]) && editor.outline.len() == 3);
    }

    /// Works on this until it is drawn.
    fn finish(editor: &mut Editor, file: &Path) {
        let start = Instant::now();
        loop {
            editor.work(Some(file), false, true, false, None);
            let has_parts = editor.parts_now().is_some() || !editor.is_pdf();
            if !editor.is_busy() && has_parts && editor.separating == 0 {
                return;
            }
            assert!(start.elapsed().as_secs() < 60);
        }
    }

    #[test]
    fn a_background_is_clicked_away_and_brought_back() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-editor-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        // A blue ring on yellow.
        let picture = image::RgbImage::from_fn(200, 160, |x, y| {
            let far = (x as f32 - 100.0).hypot(y as f32 - 80.0);
            image::Rgb(if (30.0..60.0).contains(&far) { [20, 40, 200] } else { [250, 220, 40] })
        });
        let file = folder.join("Ring.png");
        picture.save(&file).unwrap();
        let mut editor = Editor::new(&egui::Context::default());
        editor.kind = Kind::Background;
        finish(&mut editor, &file);
        let there = |editor: &Editor, x: usize, y: usize| {
            let Some(Open { picture: Ok(picture), .. }) = &editor.open else { panic!("nothing is open") };
            picture.preview().sheet().pixels[y * 200 + x][4]
        };
        assert_eq!(there(&editor, 5, 5), 255);
        editor.remember();
        editor.draft.cut.points.push([0.05, 0.05]);
        finish(&mut editor, &file);
        assert_eq!([(5, 5), (100, 30), (100, 80)].map(|(x, y)| there(&editor, x, y)), [0, 255, 255]);
        editor.draft.cut.everywhere = true;
        finish(&mut editor, &file);
        assert_eq!([(5, 5), (100, 30), (100, 80)].map(|(x, y)| there(&editor, x, y)), [0, 255, 0]);

        // Nothing is changed as long as files are saved, or until something else needs it.
        assert!(editor.work(Some(&file), false, true, true, None).is_empty() && edit::of(&file).is_empty());
        assert_eq!(editor.work(Some(&file), false, false, false, None), [file.clone()]);
        assert_eq!(edit::of(&file).cut.points, [[0.05, 0.05]]);
        assert!(editor.work(Some(&file), false, false, true, None).is_empty());

        // The ring becomes a file of its own, without the background.
        editor.outline = vec![[0.1, 0.1], [0.9, 0.1], [0.9, 0.9], [0.1, 0.9]];
        editor.separate = true;
        editor.work(Some(&file), false, false, false, None);
        finish(&mut editor, &file);
        let made = editor.made.pop().unwrap();
        let sheet = crate::read::read_sheet(&made, false).unwrap();
        assert!(sheet.pixels[0][4] == 0 && sheet.pixels[sheet.width * (sheet.height / 2) + sheet.width / 2][4] == 0);
        assert!(sheet.pixels.iter().filter(|pixel| pixel[4] > 200).count() > 7000);
        assert!(editor.outline.is_empty() && editor.message.is_some());

        // Clicking there again brings it back.
        let _ = editor.todo.send(Todo::Find { at: [0.5, 0.5], cut: editor.draft.cut.clone() });
        let start = Instant::now();
        while !editor.draft.cut.points.is_empty() {
            editor.work(Some(&file), false, false, false, None);
            assert!(start.elapsed().as_secs() < 60);
        }
        // Going to another tool keeps it.
        editor.kind = Kind::Move;
        assert_eq!(editor.work(Some(&file), false, false, false, None), [file.clone()]);
        assert!(edit::of(&file).is_empty() && !editor.is_on());
        crate::paste::throw_away(&made);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_selection_past_the_sheet_ends_at_its_edge() {
        let past = [[-0.5, 0.5], [0.5, -0.5], [1.5, 0.5], [0.5, 1.5]];
        let kept = on_sheet_only(&past);
        assert!(kept.iter().all(|place| place.iter().all(|v| (0.0..=1.0).contains(v))), "{kept:?}");
        assert_eq!(kept.len(), 8);
        assert!(on_sheet_only(&[[2.0, 2.0], [3.0, 2.0], [3.0, 3.0]]).is_empty());
        let inside = [[0.2, 0.2], [0.8, 0.2], [0.5, 0.8]];
        assert_eq!(on_sheet_only(&inside), inside);
    }
}
