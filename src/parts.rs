//! Parts of the window that both modes use.

use std::{
    path::{Path, PathBuf},
    process::Command as Process,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Button, Color32, CursorIcon, Frame, Label, Layout, Margin, Painter, Pos2, Rect, Response,
    RichText, ScrollArea, Sense, Slider, Stroke, TextureHandle, Ui, UiBuilder, Vec2, vec2,
};

use crate::{
    Mode,
    image_file::{KINDS, is_image, is_pdf, is_usable},
    look::{self, AROUND, bold, look, number, slide, tick},
    settings::{Backdrop, Hold, Output, Settings, WIDEST},
    thumb::Thumb,
};

// ----------------------------------------------------------------------- list

pub enum Status {
    Waiting,
    Saving,
    Saved(Vec<PathBuf>),
    /// The file can't be used at all.
    Unreadable(String),
    NotSaved(String),
}

impl Status {
    pub fn can_save(&self) -> bool {
        matches!(self, Self::Waiting | Self::NotSaved(_))
    }

    /// Puts a file that was already saved back in line.
    pub fn save_again(&mut self) {
        if matches!(self, Self::Saved(_)) {
            *self = Self::Waiting;
        }
    }
}

/// How far along a file is, from 0 to 1. Only the steps are known, so in between
/// the bar moves along by how long the step usually takes.
pub struct Progress {
    pub step: &'static str,
    from: f32,
    to: f32,
    seconds: f32,
    pub since: Instant,
}

impl Progress {
    pub fn new(step: &'static str, from: f32, to: f32, seconds: f32) -> Option<Self> {
        Some(Self { step, from, to, seconds, since: Instant::now() })
    }

    /// Slows down towards the end of the step, and never gets past it.
    pub fn part(&self) -> f32 {
        let time = self.since.elapsed().as_secs_f32() / self.seconds;
        self.from + (self.to - self.from) * (1.0 - (-1.8 * time).exp())
    }
}

/// A file in the list.
pub struct Row<'a> {
    pub path: &'a Path,
    pub status: &'a Status,
    pub progress: Option<&'a Progress>,
    /// Shown in the preview.
    pub chosen: bool,
    /// Opened and worked out.
    pub ready: bool,
    pub thumb: Option<&'a Thumb>,
}

/// What a mode wants the rest of the app to do.
#[derive(Default)]
pub struct Wishes {
    pub keep_settings: bool,
    pub paste: bool,
    pub choose: bool,
    /// Files that go to another mode.
    pub moved: Option<(Vec<PathBuf>, Mode)>,
    /// Go to where the background of the file on the screen can be removed.
    pub background: bool,
    /// Files to merge into one.
    pub merge: Option<Vec<PathBuf>>,
}

/// Asks for images and PDFs.
pub fn choose_files(title: &str) -> Option<Vec<PathBuf>> {
    let kinds: Vec<&str> = KINDS.into_iter().chain(["pdf", "ai", "eps", "eml", "msg", "zip"]).collect();
    crate::icon::dialog().set_title(title).add_filter("Images, PDFs, Illustrator files, mails and zip files", &kinds).pick_files()
}

/// What was done with the list.
pub enum Picked {
    Select(PathBuf),
    /// Save only these.
    Save(Vec<PathBuf>),
    Remove(Vec<PathBuf>),
    /// Take them to another mode.
    Move(Vec<PathBuf>, Mode),
    /// Add the shapes that were made of them to another mode.
    Send(Vec<PathBuf>, Mode),
    /// Go to where its background can be removed.
    Background(PathBuf),
    /// Put them together in one new file.
    Merge(Vec<PathBuf>),
    /// Put them right before this one in the list, or else at the end.
    Reorder(Vec<PathBuf>, Option<PathBuf>),
}

/// Goes up by one for every change that Ctrl+Z can undo, to know which came last.
pub fn undo_tick() -> u64 {
    static TICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    TICK.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Files that are dragged in a list, and the way of working that list belongs to.
#[derive(Clone)]
pub struct Dragged {
    pub files: Vec<PathBuf>,
    pub from: Mode,
}

fn dragged_id() -> egui::Id {
    egui::Id::unique("files dragged in the list")
}

/// The files dragged in a list now, if any.
pub fn dragged(ctx: &egui::Context) -> Option<Dragged> {
    ctx.data(|d| d.get_temp(dragged_id()))
}

fn tabs_id() -> egui::Id {
    egui::Id::unique("places of the tabs")
}

/// Where the tab of each way of working is, so that files can be dragged to it.
pub fn note_tabs(ctx: &egui::Context, tabs: Vec<(Rect, Mode)>) {
    ctx.data_mut(|d| d.insert_temp(tabs_id(), tabs));
}

/// The way of working whose tab is at this place.
pub fn tab_at(ctx: &egui::Context, at: Pos2) -> Option<Mode> {
    let tabs: Vec<(Rect, Mode)> = ctx.data(|d| d.get_temp(tabs_id())).unwrap_or_default();
    tabs.into_iter().find(|(place, _)| place.expand(6.0).contains(at)).map(|(_, mode)| mode)
}

/// Puts these files right before another one, or at the end.
pub fn reorder<T>(items: &mut Vec<T>, files: &[PathBuf], before: Option<&Path>, path: impl Fn(&T) -> &PathBuf) {
    let (mut moved, mut rest): (Vec<T>, Vec<T>) = std::mem::take(items).into_iter().partition(|item| files.contains(path(item)));
    moved.sort_by_key(|item| files.iter().position(|file| file == path(item)));
    let at = before.and_then(|before| rest.iter().position(|item| path(item) == before)).unwrap_or(rest.len());
    let tail = rest.split_off(at);
    rest.extend(moved);
    rest.extend(tail);
    *items = rest;
}

/// How the list looks, and what can be done with it.
pub struct ListOptions {
    pub height: f32,
    pub backdrop: Backdrop,
    pub mode: Mode,
    pub saving: bool,
    /// Whether there is anything to make.
    pub can_save: bool,
}

/// What to take off the list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clearing {
    All,
    Saved,
}

/// The controls on the right. The scroll bar goes in the margin beside them, not on top of them.
pub fn scroll_controls(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let wide = ui.available_width();
    let mut place = ui.available_rect_before_wrap();
    ui.advance_cursor_after_rect(place);
    place.max.x += 14.0;
    let mut ui = ui.new_child(UiBuilder::new().max_rect(place));
    ScrollArea::vertical().auto_shrink([false, false]).show(&mut ui, |ui| {
        ui.set_max_width(wide);
        add(ui);
    });
}

/// The files, with a picture of each. `marked` are the selected ones, of which one is in the
/// preview: more of them with Ctrl or Shift. A right-click tells what can be done with those.
pub fn list<'a>(ui: &mut Ui, options: &ListOptions, marked: &mut Vec<PathBuf>, rows: impl Iterator<Item = Row<'a>>) -> Option<Picked> {
    let rows: Vec<Row> = rows.collect();
    marked.retain(|path| rows.iter().any(|row| row.path == path));
    let chosen = rows.iter().position(|row| row.chosen);
    if let Some(chosen) = chosen.map(|at| rows[at].path).filter(|chosen| marked.iter().all(|path| path != chosen)) {
        *marked = vec![chosen.to_owned()];
    }
    let (mut picked, mut clicked) = (None, None);
    let mut places = Vec::new();
    // In the list that is greyed out, the file under the pointer shows as it is.
    let lit_id = egui::Id::unique(("file under the pointer", options.mode as u8));
    let lit: Option<PathBuf> = ui.data(|d| d.get_temp(lit_id));
    let mut now_lit = None;
    let area = ScrollArea::vertical().max_height(options.height).auto_shrink([false, false]).show(ui, |ui| {
        let asleep = ui.opacity() < 1.0;
        for (at, row) in rows.iter().enumerate() {
            let is_marked = marked.iter().any(|path| path == row.path);
            let (response, name_place) = ui
                .scope(|ui| {
                    if asleep && lit.as_deref() == Some(row.path) {
                        ui.set_opacity(1.0);
                    }
                    draw_row(ui, row, is_marked, options.backdrop)
                })
                .inner;
            if asleep && response.hovered() {
                now_lit = Some(row.path.to_owned());
            }
            places.push(response.rect);
            if response.double_clicked() && !options.saving {
                start_renaming(ui, row.path);
            }
            rename(ui, row.path, name_place);
            if response.drag_started() && !options.saving {
                let files = if is_marked { marked.clone() } else { vec![row.path.to_owned()] };
                let dragged = Dragged { files, from: options.mode };
                ui.data_mut(|d| d.insert_temp(dragged_id(), dragged));
            }
            let seen = egui::Id::unique("chosen file");
            if row.chosen && ui.data(|d| d.get_temp::<PathBuf>(seen)).as_deref() != Some(row.path) {
                // One that was just added can be below the others, with more below it.
                response.scroll_to_me((marked.len() > 1).then_some(Align::Min));
                ui.data_mut(|d| d.insert_temp(seen, row.path.to_owned()));
            }
            if response.clicked() {
                clicked = Some(at);
            }
            // Ctrl or Shift adds files to those selected.
            if let Some(pointer) = response.hover_pos()
                && ui.input(|i| i.modifiers.command || i.modifiers.shift)
            {
                crate::editor::Badge::Add.draw(ui, pointer);
            }
            response.context_menu(|ui| {
                let these = if is_marked { marked.clone() } else { vec![row.path.to_owned()] };
                picked = file_menu(ui, options, these, matches!(row.status, Status::Unreadable(_))).or(picked.take());
            });
        }
    });
    if now_lit != lit {
        ui.data_mut(|d| d.insert_temp(lit_id, now_lit));
        ui.ctx().request_repaint();
    }
    if let Some(moved) = dragged(ui.ctx()).filter(|dragged| dragged.from == options.mode) {
        picked = drag_files(ui, &rows, &places, area.inner_rect, moved).or(picked);
    }
    if let Some(at) = clicked {
        let path = rows[at].path.to_owned();
        let (more, up_to) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        match chosen {
            Some(from) if up_to => {
                *marked = rows[from.min(at)..=from.max(at)].iter().map(|row| row.path.to_owned()).collect();
            }
            Some(_) if more && marked.contains(&path) => {
                // Another one takes its place in the preview.
                marked.retain(|other| *other != path);
                if rows[at].chosen {
                    picked = marked.last().cloned().map(Picked::Select);
                }
            }
            Some(_) if more => marked.push(path),
            _ => {
                *marked = vec![path.clone()];
                picked = Some(Picked::Select(path));
            }
        }
    }
    picked
}

/// Starts dragging files of a list that can only be dragged to the tabs.
pub fn start_dragging(ui: &Ui, files: Vec<PathBuf>, from: Mode) {
    ui.data_mut(|d| d.insert_temp(dragged_id(), Dragged { files, from }));
}

/// Files of such a list that are let go on a tab, and that tab.
pub fn dragged_out(ui: &Ui, from: Mode) -> Option<(Vec<PathBuf>, Mode)> {
    let moved = dragged(ui.ctx()).filter(|dragged| dragged.from == from)?;
    match drag_files(ui, &[], &[], Rect::NOTHING, moved)? {
        Picked::Move(files, mode) => Some((files, mode)),
        _ => None,
    }
}

/// Files dragged in the list: a line where they would go, or the tab they would go to.
fn drag_files(ui: &Ui, rows: &[Row], places: &[Rect], list: Rect, moved: Dragged) -> Option<Picked> {
    let pointer = ui.input(|i| i.pointer.latest_pos())?;
    // Add bleed's two lists are one tab.
    let tab = tab_at(ui.ctx(), pointer).filter(|mode| *mode != moved.from && !(*mode == Mode::Bleed && moved.from == Mode::Single));
    // The row it would go before.
    let before = places.iter().position(|place| pointer.y < place.center().y);
    let let_go = ui.input(|i| !i.pointer.any_down());
    if let_go {
        ui.data_mut(|d| d.remove::<Dragged>(dragged_id()));
        if let Some(mode) = tab {
            return Some(Picked::Move(moved.files, mode));
        }
        if !list.contains(pointer) {
            return None;
        }
        let before = before.map(|at| rows[at].path.to_owned());
        // Dropped where it was.
        let first = rows.iter().position(|row| moved.files.iter().any(|file| file == row.path));
        let stays = moved.files.len() == 1 && first.is_some_and(|first| before.as_ref().is_some_and(|b| *b == rows[first].path || first + 1 < rows.len() && *b == rows[first + 1].path) || before.is_none() && first + 1 == rows.len());
        return (!stays).then_some(Picked::Reorder(moved.files, before));
    }
    let look = look(ui);
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("dragged files")));
    if tab.is_none() && list.contains(pointer) {
        let y = match before {
            Some(at) => places[at].top(),
            None => places.last().map_or(list.top(), |place| place.bottom()),
        };
        painter.hline(list.x_range(), y, Stroke::new(2.0, look.accent));
    }
    let count = moved.files.len();
    let what = if count == 1 { file_name(&moved.files[0]) } else { format!("{count} files") };
    let text = match tab {
        Some(mode) => format!("Move {what} to {}", Mode::ALL.iter().find(|(m, _)| *m == mode).map_or("", |(_, name)| *name)),
        None => what,
    };
    let galley = painter.layout_no_wrap(text, egui::FontId::proportional(13.0), look.ink);
    let place = Rect::from_min_size(pointer + vec2(16.0, 10.0), galley.size() + vec2(16.0, 10.0));
    painter.rect(place, 2.0, look.panel, Stroke::new(1.0, look.accent), egui::StrokeKind::Inside);
    painter.galley(place.min + vec2(8.0, 5.0), galley, look.ink);
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    ui.ctx().request_repaint();
    None
}

/// Where files can be moved from a list, and what that is called. Add bleed sorts files by
/// their alignment marks itself, so it is only one place from elsewhere.
pub fn move_to(from: Mode) -> Vec<(Mode, &'static str)> {
    let names = Mode::ALL.into_iter().filter(|(mode, _)| *mode != from);
    let names = names.filter(|(mode, _)| *mode != Mode::Single || from == Mode::Bleed);
    // Vectors are made in Touch-up, from the same list.
    let names = names.filter(|(mode, _)| *mode != Mode::Vector && !(from == Mode::Vector && *mode == Mode::Ai));
    let names = names.map(|(mode, name)| match (from, mode) {
        (Mode::Bleed, Mode::Single) => (mode, "the list without marks"),
        (Mode::Single, Mode::Bleed) => (mode, "the list with marks"),
        _ => (mode, name),
    });
    names.collect()
}

/// The list of files with alignment marks beside the one of files without, each with its
/// own scrolling. `side` draws one, given its height and whether it is the left one. The
/// other one than `left_on` says is greyed out, as Save doesn't save its files. Each has a
/// button to empty only that list: `cleared` tells which was.
pub fn two_lists<A>(
    ui: &mut Ui,
    height: f32,
    counts: [usize; 2],
    left_on: bool,
    busy: bool,
    cleared: &mut [bool; 2],
    mut side: impl FnMut(&mut Ui, f32, bool) -> A,
) -> (A, A) {
    let (wide, gap) = (ui.available_width(), 10.0);
    let half = ((wide - gap) / 2.0).floor();
    let room = (height - HEAD - GAP).max(40.0);
    let whole = ui.allocate_ui_with_layout(vec2(wide, height), Layout::left_to_right(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let a = ui
            .push_id("with marks", |ui| {
                ui.allocate_ui_with_layout(vec2(half, height), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(half);
                    if !left_on {
                        ui.multiply_opacity(ASLEEP);
                    }
                    cleared[0] = heading_of(ui, half, "With marks", counts[0], busy);
                    side(ui, room, true)
                })
                .inner
            })
            .inner;
        let b = ui
            .push_id("without marks", |ui| {
                ui.allocate_ui_with_layout(vec2(half, height), Layout::top_down(Align::Min), |ui| {
                    ui.set_width(half);
                    if left_on {
                        ui.multiply_opacity(ASLEEP);
                    }
                    cleared[1] = heading_of(ui, half, "Without marks", counts[1], busy);
                    side(ui, room, false)
                })
                .inner
            })
            .inner;
        (a, b)
    });
    let line = whole.response.rect;
    let x = line.left() + half + gap / 2.0;
    ui.painter().vline(x, line.y_range(), Stroke::new(1.0, look(ui).line));
    whole.inner
}

/// How much of the list that isn't used shows.
const ASLEEP: f32 = 0.4;

/// The name and size of one of the two lists, and a button to empty only that one, which
/// asks first. Gives true when it should be emptied.
fn heading_of(ui: &mut Ui, wide: f32, name: &str, count: usize, busy: bool) -> bool {
    let asking_id = egui::Id::unique(("clearing one list", name));
    let mut asking = ui.data(|d| d.get_temp::<bool>(asking_id)).unwrap_or(false) && count > 0 && !busy;
    let mut clear = false;
    ui.allocate_ui_with_layout(vec2(wide, HEAD), Layout::left_to_right(Align::Center), |ui| {
        let small = |text: &str| RichText::new(text).size(12.0);
        // A small button without a frame, as the one above the lists.
        let button = |ui: &mut Ui, text: &str| {
            ui.visuals_mut().widgets.inactive.fg_stroke.color = look(ui).soft;
            ui.add(Button::new(small(text)).frame(false).min_size(vec2(0.0, HEAD)))
        };
        if asking {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(small(&format!("Clear {count}?")).weak());
            if button(ui, "No").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                asking = false;
            }
            if ui.add(Button::new(small("Yes")).min_size(vec2(0.0, HEAD))).clicked() {
                (clear, asking) = (true, false);
            }
            return;
        }
        ui.label(small(name).weak());
        ui.label(small(&count.to_string()).color(look(ui).soft));
        if count == 0 {
            return;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // A cross on both, as the word doesn't fit beside the longer name.
            let about = format!("Empties only the list {}. Nothing is deleted from your computer", name.to_lowercase());
            let pressed = ui.add_enabled_ui(!busy, |ui| button(ui, "×")).inner.on_hover_text(about);
            asking = pressed.clicked();
        });
    });
    ui.data_mut(|d| d.insert_temp(asking_id, asking));
    clear
}

/// What can be done with files in the list.
fn file_menu(ui: &mut Ui, options: &ListOptions, files: Vec<PathBuf>, unreadable: bool) -> Option<Picked> {
    ui.set_min_width(190.0);
    let count = files.len();
    let these = |one: &str, more: &str| if count == 1 { one.to_owned() } else { more.replace('#', &count.to_string()) };
    let (free, can_save) = (!options.saving, options.can_save && !options.saving && !(count == 1 && unreadable));
    let mut picked = None;
    let mut item = |ui: &mut Ui, on: bool, name: String, what: &dyn Fn(Vec<PathBuf>) -> Picked| {
        if ui.add_enabled(on, Button::new(name)).clicked() {
            picked = Some(what(files.clone()));
            ui.close();
        }
    };
    item(ui, can_save, these("Save only this file", "Save only these # files"), &Picked::Save);
    item(ui, free, these("Remove from the list", "Remove these # from the list"), &Picked::Remove);
    if count > 1 && matches!(options.mode, Mode::Bleed | Mode::Single) {
        ui.separator();
        item(ui, free, format!("Merge these {count} into one"), &Picked::Merge);
    }
    if count == 1 {
        ui.separator();
        item(ui, !unreadable, "Remove its background".into(), &|files| Picked::Background(files[0].clone()));
    }
    ui.separator();
    for (mode, name) in move_to(options.mode) {
        // Beside sending the vector, it is the file that was opened that moves.
        let (one, more) = if options.mode == Mode::Vector { ("Move original", "Move # originals") } else { ("Move file", "Move # files") };
        let text = format!("{} to {name}", these(one, more));
        item(ui, free, text, &|files| Picked::Move(files, mode));
    }
    if options.mode == Mode::Vector {
        ui.separator();
        for (mode, name) in move_to(options.mode) {
            let text = format!("{} to {name}", these("Send vector", "Send # vectors"));
            item(ui, free && !unreadable, text, &|files| Picked::Send(files, mode));
        }
    }
    picked
}

/// The files that are added, below the ones that are already there. What is added again goes
/// down too. Gives the ones that can be used, which are then selected.
pub fn put_last<T>(items: &mut Vec<T>, files: &[PathBuf], path: impl Fn(&T) -> &PathBuf) -> Vec<PathBuf> {
    items.sort_by_key(|item| files.iter().position(|file| file == path(item)).map_or(0, |at| at + 1));
    files.iter().filter(|file| is_image(file) || is_pdf(file)).cloned().collect()
}

/// Moves these files to right below `source`, in their order, for files that were made of it.
pub fn put_after<T>(items: &mut Vec<T>, files: &[PathBuf], source: &Path, path: impl Fn(&T) -> &PathBuf) {
    let (mut made, rest): (Vec<T>, Vec<T>) = std::mem::take(items).into_iter().partition(|item| files.contains(path(item)));
    made.sort_by_key(|item| files.iter().position(|file| file == path(item)));
    let at = rest.iter().position(|item| path(item) == source).map_or(rest.len(), |at| at + 1);
    let mut rest = rest;
    let tail = rest.split_off(at);
    rest.extend(made);
    rest.extend(tail);
    *items = rest;
}

/// Room for the picture of a file, and where the text beside it starts.
const THUMB: Vec2 = vec2(48.0, 40.0);
const TEXT: f32 = 62.0;
/// Words beside the picture need this much room, or else they go below it.
const WORDS: f32 = 84.0;

fn draw_row(ui: &mut Ui, item: &Row, marked: bool, backdrop: Backdrop) -> (Response, Rect) {
    let fill = if item.chosen || marked { ui.visuals().faint_bg_color } else { Color32::TRANSPARENT };
    let margin = Margin { left: 8, right: 8, top: 8, bottom: 9 };
    let frame = Frame::new().fill(fill).corner_radius(2).inner_margin(margin);
    // Why a file can't be used, which gets the whole width below the picture, as it is long.
    let problem = match item.status {
        Status::Unreadable(why) => Some(("Can't be opened", why)),
        Status::NotSaved(why) => Some(("Not saved", why)),
        _ => None,
    };
    let say = |ui: &mut Ui, narrow: bool| match item.status {
        Status::Waiting | Status::Saving => {
            let text = match item.progress {
                Some(progress) => progress.step,
                None if !item.ready => "Waiting to open",
                None => "Ready to save",
            };
            let label = Label::new(RichText::new(text).weak());
            ui.add(if narrow { label.truncate() } else { label });
        }
        Status::Saved(made) => {
            let names: Vec<String> = made.iter().map(|to| file_name(to)).collect();
            let text = match names.len() {
                0 | 1 if narrow => "Saved".into(),
                many if narrow => format!("{many} files saved"),
                ..=3 => format!("Saved as {}", names.join(" and ")),
                many => format!("Saved as {many} files"),
            };
            let text = RichText::new(text);
            ui.add(Label::new(text.color(good_colour(ui))).wrap());
        }
        Status::Unreadable(_) | Status::NotSaved(_) => {
            ui.colored_label(warning_colour(ui), problem.map_or("", |(short, _)| short));
        }
    };
    let row = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let top = ui.cursor().top();
        // With two lists side by side there is no room for words beside the picture.
        let narrow = ui.available_width() - TEXT - 20.0 < WORDS;
        let mut name_place = Rect::NOTHING;
        let middle = ui
            .horizontal_top(|ui| {
                // Room for a small picture on the left.
                ui.add_space(TEXT - 8.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    name_place = ui.add(Label::new(shown_name(item.path)).truncate().selectable(false)).rect;
                    ui.style_mut().override_text_style = Some(egui::TextStyle::Small);
                    // Leave room for the check mark.
                    let room = vec2(ui.available_width() - 20.0, 0.0);
                    if narrow {
                        return top + THUMB.y - 8.0;
                    }
                    let text = ui.allocate_ui(room, |ui| say(ui, false));
                    text.response.rect.center().y
                })
                .inner
            })
            .inner;
        if narrow || problem.is_some() {
            let below_picture = top + THUMB.y + 2.0;
            if ui.cursor().top() < below_picture {
                ui.add_space(below_picture - ui.cursor().top());
            }
            ui.style_mut().override_text_style = Some(egui::TextStyle::Small);
        }
        if narrow {
            say(ui, true);
        }
        if let Some((_, why)) = problem {
            ui.add(Label::new(RichText::new(why).color(warning_colour(ui))).wrap());
        }
        (middle, name_place)
    });
    let (text_middle, name_place) = row.inner;
    let place = row.response.rect;
    let middle = place.left_top() + vec2(6.0 + THUMB.x / 2.0, 26.0);
    draw_thumb(ui, Rect::from_center_size(middle, THUMB), item, backdrop);
    let check = match item.status {
        Status::Saved(_) => Some(good_colour(ui)),
        Status::Waiting if item.ready => Some(ui.visuals().weak_text_color()),
        _ => None,
    };
    if let Some(progress) = item.progress {
        draw_bar(ui, place, progress.part());
    } else if let Some(colour) = check {
        draw_check(ui, egui::pos2(place.right() - 16.0, text_middle), colour);
    }
    let about = match crate::settings::save_name(item.path) {
        Some(_) => format!("{}\nSaved under the name you gave it. Double-click to change it", item.path.display()),
        None => format!("{}\nDouble-click to give what is saved another name", item.path.display()),
    };
    let about = match item.status {
        Status::Saved(made) if !made.is_empty() => {
            let names: Vec<String> = made.iter().map(|to| file_name(to)).collect();
            format!("{about}\nSaved as {}", names.join(", "))
        }
        _ => about,
    };
    let row = row.response.interact(Sense::click_and_drag()).on_hover_text(about);
    row.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, item.chosen || marked, shown_name(item.path)));
    (row, name_place)
}

/// The name of a file in the list: the one chosen for saving it, if there is one.
fn shown_name(path: &Path) -> String {
    match crate::settings::save_name(path) {
        Some(name) => match path.extension() {
            Some(kind) => format!("{name}.{}", kind.to_string_lossy()),
            None => name,
        },
        None => file_name(path),
    }
}

/// The file whose name is being typed, and what has been typed so far.
#[derive(Clone)]
struct Renaming {
    file: PathBuf,
    text: String,
    started: bool,
}

fn renaming_id() -> egui::Id {
    egui::Id::unique("renaming a file")
}

fn start_renaming(ui: &Ui, file: &Path) {
    let text = crate::settings::save_name(file).unwrap_or_else(|| file.file_stem().unwrap_or_default().to_string_lossy().into_owned());
    ui.data_mut(|d| d.insert_temp(renaming_id(), Renaming { file: file.to_owned(), text, started: false }));
}

/// The box for typing a new name over the name in the list, which grows past the list when
/// the name is long, so all of it shows. Enter or clicking elsewhere keeps it, Escape doesn't.
fn rename(ui: &Ui, file: &Path, over: Rect) {
    let Some(mut renaming) = ui.data(|d| d.get_temp::<Renaming>(renaming_id())).filter(|r| r.file == file) else { return };
    let font = egui::TextStyle::Body.resolve(ui.style());
    let wide = ui.painter().layout_no_wrap(renaming.text.clone(), font.clone(), Color32::WHITE).size().x + 24.0;
    let width = wide.max(over.width() + 8.0).max(120.0);
    let id = renaming_id().with("box");
    let area = egui::Area::new(renaming_id().with("area")).order(egui::Order::Foreground).fixed_pos(over.left_top() - vec2(5.0, 4.0));
    let mut done = None;
    area.show(ui.ctx(), |ui| {
        Frame::popup(ui.style()).inner_margin(Margin::symmetric(2, 1)).show(ui, |ui| {
            let edit = egui::TextEdit::singleline(&mut renaming.text).id(id).font(font).desired_width(width);
            let response = ui.add(edit);
            if !renaming.started {
                response.request_focus();
                // All of it is chosen, so typing replaces it.
                let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(renaming.text.chars().count()));
                state.cursor.set_char_range(Some(all));
                state.store(ui.ctx(), id);
                renaming.started = true;
            } else if response.lost_focus() {
                done = Some(!ui.input(|i| i.key_pressed(egui::Key::Escape)));
            }
            response.on_hover_text("The name that what is saved of this file gets. Enter keeps it, Escape doesn't. Empty goes back to the file's own name");
        });
    });
    renaming.text.retain(crate::settings::fits_in_name);
    match done {
        Some(keep) => {
            if keep {
                crate::settings::set_save_name(file, &renaming.text);
            }
            ui.data_mut(|d| d.remove::<Renaming>(renaming_id()));
        }
        None => {
            ui.data_mut(|d| d.insert_temp(renaming_id(), renaming));
        }
    }
}

/// The number of files, and the button to empty the list. Gives true when the
/// list should be emptied.
pub fn list_header<'a>(
    ui: &mut Ui,
    files: impl Iterator<Item = &'a Status>,
    clearing: &mut bool,
    saving: bool,
) -> Option<Clearing> {
    let (mut all, mut saved) = (0, 0);
    for status in files {
        all += 1;
        saved += usize::from(matches!(status, Status::Saved(_)));
    }
    let count = match all {
        0 => "No files".to_string(),
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    };
    let mut clear = None;
    let text = if *clearing { format!("Clear {count}?") } else { count };
    // The buttons go below the words if they don't fit beside them.
    let wide = |text: &str| {
        let font = egui::TextStyle::Button.resolve(ui.style());
        ui.painter().layout_no_wrap(text.into(), font, egui::Color32::WHITE).size().x + 2.0 * ui.spacing().button_padding.x
    };
    let buttons = match *clearing {
        true => wide("Cancel") + wide("Yes, clear") + 16.0,
        false if saved > 0 => wide("Clear files") + wide("Clear saved") + 14.0,
        false => wide("Clear files") + 8.0,
    };
    let two_rows = all > 0 && wide(&text) + buttons + 12.0 > ui.available_width();
    if two_rows {
        ui.add_space(4.0);
        ui.label(RichText::new(&text).weak());
    }
    let size = vec2(ui.available_width(), 28.0);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        if !two_rows {
            ui.label(RichText::new(text).weak());
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if all == 0 {
                return;
            }
            if !*clearing {
                ui.visuals_mut().widgets.inactive.fg_stroke.color = look(ui).soft;
                let button = ui.add_enabled(!saving, Button::new("Clear files").frame(false));
                let button = button.on_hover_text("Empties the list. Nothing is deleted from your computer");
                *clearing = button.clicked();
                if saved > 0 {
                    ui.add_space(6.0);
                    let button = ui.add_enabled(!saving, Button::new("Clear saved").frame(false));
                    let about = "Takes the files that are saved off this list. Nothing is deleted from your computer";
                    clear = button.on_hover_text(about).clicked().then_some(Clearing::Saved);
                }
                return;
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) || saving {
                *clearing = false;
            }
            clear = ui.add(primary(ui, "Yes, clear")).clicked().then_some(Clearing::All);
        });
    });
    clear
}

/// How many files were saved, and one of the files that were made.
pub fn count_saved<'a>(all: impl Iterator<Item = &'a Status>) -> (usize, Option<PathBuf>) {
    let saved = all.filter_map(|status| if let Status::Saved(made) = status { Some(made) } else { None });
    saved.fold((0, None), |(count, _), made| (count + 1, made.first().cloned()))
}

// --------------------------------------------------------------------- footer

/// Everything below the list.
pub struct Footer<'a> {
    pub saving: bool,
    /// Number of files that can be saved.
    pub waiting: usize,
    pub output: &'a mut Output,
    /// Whether vector artwork is saved as an image.
    pub as_image: Option<&'a mut bool>,
    /// Whether each logo of a sheet gets a group of its own, and whether a file instead.
    pub apart: Option<(&'a mut bool, &'a mut bool)>,
    /// The last file that was made.
    pub saved: Option<&'a Path>,
    /// Whether the file on the screen can be saved by itself.
    pub this: bool,
    /// Only the buttons that save are shown, and a line to show the rest again.
    pub hidden: &'a mut bool,
    /// The bleed in millimetres, for files with alignment marks, which all get the same.
    pub bleed: Option<&'a mut f32>,
    /// Whether vector artwork stays vector, with the bleed below it as a picture.
    pub keep_vector: Option<&'a mut bool>,
    /// Ways of saving kept under a name, each a button that saves the file on the screen.
    pub presets: Option<&'a mut Vec<crate::settings::Preset>>,
}

#[derive(Default)]
pub struct Pressed {
    pub save: bool,
    /// Only the file on the screen.
    pub save_this: bool,
    /// Something about what to save was changed.
    pub changed: bool,
    /// What was saved before isn't all that is wanted now.
    pub again: bool,
    /// The bleed is being dragged, so it isn't used yet.
    pub bleed_dragged: bool,
    /// Save only the file on the screen, the way this preset says.
    pub preset: Option<usize>,
}

/// For the buttons that paste.
pub const PASTE_HINT: &str = "A copied image, or files copied in a folder. Ctrl+V does the same";

const LINE: f32 = 30.0;
const THIN: f32 = 24.0;
const GAP: f32 = 8.0;
/// The small headings, and the buttons for what to make.
const HEAD: f32 = 16.0;
const CHIP: f32 = 30.0;
/// How far a tick that belongs to the one above it is moved in.
const INDENT: f32 = 26.0;

impl Footer<'_> {
    /// Whether the tick for the original in a file of its own is shown, as it only
    /// does something with All in one.
    fn shows_original_apart(&self) -> bool {
        self.output.original && self.output.together && self.output.more_than_one()
    }

    pub fn height(&self) -> f32 {
        let saved = f32::from(self.saved.is_some()) * (LINE + GAP) + self.presets.as_ref().map_or(0.0, |all| presets_height(all.len()) + GAP);
        if *self.hidden {
            return 42.0 + GAP + HEAD + GAP + THIN + GAP + 6.0 + saved + 24.0;
        }
        let bleed = f32::from(self.bleed.is_some()) * (BLEED_FIELD + GAP);
        let ticks = 4.0
            + f32::from(self.keep_vector.is_some())
            + f32::from(self.shows_original_apart())
            + f32::from(self.as_image.is_some())
            + 2.0 * f32::from(self.apart.is_some());
        let top = 2.0 * (HEAD + GAP) + CHIP + GAP + 6.0;
        42.0 + GAP + top + bleed + ticks * (THIN + GAP) + saved + 24.0
    }

    pub fn show(mut self, ui: &mut Ui) -> Pressed {
        let mut pressed = Pressed::default();
        let original_apart = self.shows_original_apart();
        // What a new preset keeps.
        let now = crate::settings::Preset {
            name: String::new(),
            output: *self.output,
            apart: self.apart.as_ref().is_some_and(|(apart, _)| **apart),
            apart_files: self.apart.as_ref().is_some_and(|(_, files)| **files),
            keep_vector: self.keep_vector.as_deref().copied().unwrap_or(false),
        };
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            let wide = ui.available_width();
            let line = |ui: &mut Ui, height: f32, content: &mut dyn FnMut(&mut Ui)| {
                let layout = Layout::left_to_right(Align::Center);
                ui.allocate_ui_with_layout(vec2(wide, height), layout, |ui| content(ui));
            };
            let heading = |ui: &mut Ui, text: &str| {
                line(ui, HEAD, &mut |ui| {
                    ui.label(RichText::new(text).size(12.0).weak());
                });
            };
            let text = match (self.saving, self.waiting) {
                (true, _) => "Saving…".to_string(),
                (_, 0 | 1) => "Save".to_string(),
                (_, n) => format!("Save all {n}"),
            };
            ui.spacing_mut().item_spacing.y = GAP;
            let ready = !self.saving && self.output.any() && self.waiting > 0;
            let free = !self.saving;
            let (before, output) = (*self.output, &mut *self.output);
            let hidden = *self.hidden;
            // Bottom up, so from the last line to the first. About saving, so below the button,
            // and there also when the rest is hidden.
            line(ui, THIN, &mut |ui| {
                let about = "Takes files off the list once they are saved. One that couldn't be saved stays";
                tick(ui, &mut output.close, "Close files when saved").on_hover_text(about);
            });
            if let Some(presets) = &mut self.presets {
                // A file that was saved already can be saved again this way.
                let can = !self.saving;
                let block = ui.allocate_ui_with_layout(vec2(wide, presets_height(presets.len())), Layout::top_down(Align::Min), |ui| {
                    preset_buttons(ui, wide, presets, &now, can)
                });
                let (chosen, changed) = block.inner;
                pressed.preset = chosen;
                pressed.changed |= changed;
            }
            line(ui, 42.0, &mut |ui| {
                // With more files, the one on the screen can be saved by itself beside them.
                let alone = self.waiting > 1 && !self.saving;
                let width = if alone { (wide - 8.0) * 0.55 } else { wide };
                let button = primary(ui, &text).min_size(vec2(width, 42.0));
                pressed.save = ui.add_enabled(ready, button).clicked();
                if alone {
                    let button = Button::new("Save this file").min_size(vec2(wide - 8.0 - width, 42.0));
                    let about = "Saves only the file on the screen";
                    pressed.save_this = ui.add_enabled(ready && self.this, button).on_hover_text(about).clicked();
                }
            });
            ui.add_space(6.0);
            if hidden {
                if let Some(to) = self.saved {
                    line(ui, LINE, &mut |ui| {
                        if ui.add(Button::new("Show in folder").min_size(vec2(wide, LINE))).clicked() {
                            show_in_folder(to);
                        }
                    });
                }
                // With the width of the bleed, where every file gets the same.
                let bleed = match &self.bleed {
                    Some(width) => format!("Bleed {width:.1} mm"),
                    None => "Bleed".to_owned(),
                };
                let made: Vec<&str> = [(output.bleed, bleed.as_str()), (output.mask, "Mask"), (output.original, "Original")]
                    .into_iter()
                    .filter_map(|(on, name)| on.then_some(name))
                    .collect();
                let made = if made.is_empty() { "Nothing".to_owned() } else { made.join(", ") };
                line(ui, HEAD, &mut |ui| {
                    ui.label(RichText::new("Make").size(12.0).weak());
                    ui.label(RichText::new(made.as_str()).size(12.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if show_or_hide(ui, "Show", "Shows what is made, and how").clicked() {
                            *self.hidden = false;
                            pressed.changed = true;
                        }
                    });
                });
                ui.add_space(2.0);
                look::divider(ui);
                return;
            }
            if let Some(keep) = &mut self.keep_vector {
                let was = **keep;
                line(ui, THIN, &mut |ui| {
                    let about = "PDFs stay as they are, sharp at any size, with the bleed below them as a picture. When \
                                 the file has no pictures in it, the mask is the shapes themselves instead of a traced path. \
                                 Not for files with parts changed here, or with red, green and blue or Lab colours, which \
                                 would look different next to the bleed. Those are saved as pictures";
                    ui.add_enabled_ui(free, |ui| tick(ui, keep, "Keep vector artwork as vector")).inner.on_hover_text(about);
                });
                pressed.changed |= was != **keep;
                pressed.again |= was != **keep;
            }
            if let Some(as_image) = &mut self.as_image {
                let was = **as_image;
                let on = free && output.bleed;
                line(ui, THIN, &mut |ui| {
                    ui.label("Save as");
                    ui.add_enabled_ui(on, |ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        ui.radio_value(*as_image, false, "Vector").on_hover_text("Shapes, sharp at any size");
                        ui.radio_value(*as_image, true, "Image").on_hover_text("Pixels, 300 per inch");
                    });
                });
                pressed.changed |= was != **as_image;
                pressed.again |= was != **as_image;
            }
            line(ui, THIN, &mut |ui| {
                let about = "The page ends right at the artwork and its bleed, instead of where the file ends";
                ui.add_enabled_ui(free, |ui| tick(ui, &mut output.trim, "No empty space around it")).inner.on_hover_text(about);
            });
            line(ui, THIN, &mut |ui| {
                let about = "Puts a clipping path along the outside of the bleed. The mask keeps its own path, without bleed";
                ui.add_enabled_ui(free && output.bleed, |ui| tick(ui, &mut output.path, "Path around the bleed"))
                    .inner
                    .on_hover_text(about)
                    .on_disabled_hover_text("For when Bleed is chosen above");
            });
            if let Some((apart, files)) = &mut self.apart {
                let was = (**apart, **files);
                line(ui, THIN, &mut |ui| {
                    ui.add_space(INDENT);
                    let about = "Every logo gets a file of its own instead, numbered logo 1, logo 2 and so on";
                    ui.add_enabled_ui(free && **apart, |ui| tick(ui, files, "As separate files instead"))
                        .inner
                        .on_hover_text(about)
                        .on_disabled_hover_text("For when Each logo in a movable group is ticked");
                });
                line(ui, THIN, &mut |ui| {
                    let about = "Every logo on the sheet is a group of its own, and all of them are grouped together, without \
                                 the alignment marks. In another program the whole sheet moves at first; ungroup it to move \
                                 the logos one by one";
                    ui.add_enabled_ui(free, |ui| tick(ui, apart, "Each logo in a movable group")).inner.on_hover_text(about);
                });
                let now = (**apart, **files);
                pressed.changed |= was != now;
                pressed.again |= was != now;
            }
            if original_apart {
                line(ui, THIN, &mut |ui| {
                    ui.add_space(INDENT);
                    let about = "Leaves the original out of the PDF with the others, and saves it as its own PDF";
                    ui.add_enabled_ui(free, |ui| tick(ui, &mut output.original_apart, "Original as separate file")).inner.on_hover_text(about);
                });
            }
            line(ui, THIN, &mut |ui| {
                let about = "One PDF with a layer for each: the original at the bottom, then the artwork with bleed, and the mask path on top";
                ui.add_enabled_ui(free && output.more_than_one(), |ui| tick(ui, &mut output.together, "All in one PDF, as layers"))
                    .inner
                    .on_hover_text(about)
                    .on_disabled_hover_text("For when more than one of Bleed, Mask and Original is chosen");
            });
            heading(ui, "Options");
            line(ui, CHIP, &mut |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let size = vec2((wide - 12.0) / 3.0, CHIP);
                ui.add_enabled_ui(free, |ui| {
                    let chips: [(&mut bool, &str, &str); 3] = [
                        (&mut output.bleed, "Bleed", "The artwork with bleed"),
                        (&mut output.mask, "Mask", "A file with only the mask path"),
                        (&mut output.original, "Original", "The artwork without bleed, in the same size"),
                    ];
                    for (on, name, about) in chips {
                        if look::choice_sized(ui, name, *on, size).on_hover_text(about).clicked() {
                            *on = !*on;
                        }
                    }
                });
            });
            line(ui, HEAD, &mut |ui| {
                ui.label(RichText::new("Make").size(12.0).weak());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if show_or_hide(ui, "Hide", "Hides these settings, and keeps the buttons that save. Each list remembers it").clicked() {
                        *self.hidden = true;
                        pressed.changed = true;
                    }
                });
            });
            if let Some(width) = &mut self.bleed {
                ui.add_space(GAP);
                let field = ui.allocate_ui_with_layout(vec2(wide, BLEED_FIELD), Layout::top_down(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    bleed_field(ui, width, free)
                });
                pressed.bleed_dragged = field.inner.dragged();
            }
            pressed.changed |= before != *output;
            pressed.again |= output.bleed && !before.bleed
                || output.mask && !before.mask
                || output.original && !before.original
                || output.trim != before.trim
                || output.bleed && output.path != before.path
                || output.one_file() != before.one_file()
                || output.original_inside() != before.original_inside();
            if let Some(to) = self.saved {
                line(ui, LINE, &mut |ui| {
                    if ui.add(Button::new("Show in folder").min_size(vec2(wide, LINE))).clicked() {
                        show_in_folder(to);
                    }
                });
            }
            ui.add_space(2.0);
            look::divider(ui);
        });
        pressed
    }
}

/// How tall the presets are: a heading, and two buttons on each line below it.
fn presets_height(count: usize) -> f32 {
    HEAD + count.div_ceil(2) as f32 * (GAP + LINE)
}

/// A preset that is being named, and the name so far.
#[derive(Clone)]
struct NamingPreset {
    at: usize,
    text: String,
    started: bool,
}

/// The presets of how to save, each a button that saves the file on the screen that way,
/// and one to make a new one from the settings chosen now. Gives the one that was clicked,
/// and whether the presets were changed.
fn preset_buttons(ui: &mut Ui, wide: f32, presets: &mut Vec<crate::settings::Preset>, now: &crate::settings::Preset, can: bool) -> (Option<usize>, bool) {
    let naming_id = egui::Id::unique("naming a preset");
    let mut naming: Option<NamingPreset> = ui.data(|d| d.get_temp(naming_id)).filter(|n: &NamingPreset| n.at < presets.len());
    let (mut chosen, mut changed, mut gone) = (None, false, None);
    ui.spacing_mut().item_spacing.y = GAP;
    ui.allocate_ui_with_layout(vec2(wide, HEAD), Layout::left_to_right(Align::Center), |ui| {
        ui.label(RichText::new("Save presets").size(12.0).weak());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let about = "Keeps the settings for saving that are chosen now, under a name. Clicking it later saves the file on \
                         the screen that way, whatever is chosen then";
            if show_or_hide(ui, "+ New preset", about).clicked() {
                let number = (1..).find(|n| presets.iter().all(|p| p.name != format!("Preset {n}"))).unwrap_or(1);
                let name = format!("Preset {number}");
                presets.push(crate::settings::Preset { name: name.clone(), ..now.clone() });
                naming = Some(NamingPreset { at: presets.len() - 1, text: name, started: false });
                changed = true;
            }
        });
    });
    let half = ((wide - 8.0) / 2.0).floor();
    for first in (0..presets.len()).step_by(2) {
        ui.allocate_ui_with_layout(vec2(wide, LINE), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for at in first..(first + 2).min(presets.len()) {
                if let Some(name) = naming.as_mut().filter(|n| n.at == at) {
                    let id = naming_id.with(at);
                    let edit = egui::TextEdit::singleline(&mut name.text).id(id).desired_width(half - 8.0);
                    let response = ui.add_sized(vec2(half, LINE), edit);
                    if !name.started {
                        response.request_focus();
                        let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                        let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(name.text.chars().count()));
                        state.cursor.set_char_range(Some(all));
                        state.store(ui.ctx(), id);
                        name.started = true;
                    } else if response.lost_focus() {
                        let new = crate::settings::clean_preset_name(&name.text);
                        if !ui.input(|i| i.key_pressed(egui::Key::Escape)) && !new.is_empty() {
                            presets[at].name = new;
                            changed = true;
                        }
                        naming = None;
                    }
                    response.on_hover_text("The name of the preset. Enter keeps it, Escape doesn't");
                    continue;
                }
                let preset = &presets[at];
                let text = RichText::new(&preset.name);
                let button = ui.add_sized(vec2(half, LINE), Button::new(text).truncate());
                let about = format!("Saves only the file on the screen, as: {}.\nRight-click to rename or delete it", preset.about());
                let button = button.on_hover_text(about);
                if button.clicked() && can {
                    chosen = Some(at);
                }
                button.context_menu(|ui| {
                    ui.set_min_width(190.0);
                    if ui.button("Rename").clicked() {
                        naming = Some(NamingPreset { at, text: presets[at].name.clone(), started: false });
                        ui.close();
                    }
                    let about = "Keeps the settings for saving that are chosen now in this preset, in place of its own";
                    if ui.button("Use the settings chosen now").on_hover_text(about).clicked() {
                        presets[at] = crate::settings::Preset { name: presets[at].name.clone(), ..now.clone() };
                        changed = true;
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Delete").clicked() {
                        gone = Some(at);
                        ui.close();
                    }
                });
            }
        });
    }
    if let Some(at) = gone {
        presets.remove(at);
        naming = None;
        changed = true;
    }
    match naming {
        Some(naming) => {
            ui.data_mut(|d| d.insert_temp(naming_id, naming));
        }
        None => ui.data_mut(|d| d.remove::<NamingPreset>(naming_id)),
    }
    (chosen, changed)
}

/// A small button without a frame, for showing or hiding the settings for saving.
fn show_or_hide(ui: &mut Ui, text: &str, about: &str) -> Response {
    ui.visuals_mut().widgets.inactive.fg_stroke.color = look(ui).soft;
    let button = Button::new(RichText::new(text).size(12.0)).frame(false).min_size(vec2(0.0, HEAD));
    ui.add(button).on_hover_text(about).on_hover_cursor(CursorIcon::PointingHand)
}

/// The buttons at the very top, for more files. Tells which one was pressed: the one to
/// choose files, or the one that pastes.
pub fn add_buttons(ui: &mut Ui) -> [bool; 2] {
    let half = vec2((ui.available_width() - ui.spacing().item_spacing.x) / 2.0, LINE);
    let pressed = ui.horizontal(|ui| {
        let add = ui.add(Button::new("Add files").min_size(half)).clicked();
        [add, ui.add(Button::new("Paste").min_size(half)).on_hover_text(PASTE_HINT).clicked()]
    });
    ui.add_space(8.0);
    look::divider(ui);
    ui.add_space(4.0);
    pressed.inner
}

/// How tall the bleed width with its slider is.
const BLEED_FIELD: f32 = 52.0;

/// The width of the bleed, in millimetres: a number to type, and a slider.
pub fn bleed_field(ui: &mut Ui, bleed: &mut f32, enabled: bool) -> Response {
    ui.add_enabled_ui(enabled, |ui| {
        let (size, layout) = (vec2(ui.available_width(), 32.0), Layout::left_to_right(Align::Center));
        let field = ui.allocate_ui_with_layout(size, layout, |ui| {
            ui.label("Bleed");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.label(number("mm").weak());
                let field = egui::DragValue::new(bleed).range(0.0..=WIDEST).speed(0.02).fixed_decimals(1);
                look::big_number(ui, field.update_while_editing(false))
            })
            .inner
        });
        let field = field.inner.on_hover_text("Click to type, or drag");
        field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, enabled, "Bleed"));
        let slider = Slider::new(bleed, 0.0..=WIDEST).step_by(0.1).show_value(false);
        let slider = slide(ui, slider, ui.available_width());
        slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, enabled, "Bleed"));
        field | slider
    })
    .inner
}

/// A name with a field for millimetres on the right.
pub fn millimetres(
    ui: &mut Ui,
    name: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    speed: f32,
    enabled: bool,
) -> Response {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let field = egui::DragValue::new(value)
                .range(range)
                .speed(speed)
                .fixed_decimals(1)
                .update_while_editing(false)
                .suffix(" mm");
            let response = ui.add_enabled(enabled, field);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, name));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.label(name));
            response
        })
        .inner
    })
    .inner
}

/// A message at the bottom of the window.
pub fn message(ui: &Ui, text: &str) {
    let place = egui::Area::new(egui::Id::unique("message")).order(egui::Order::Tooltip);
    place.anchor(egui::Align2::CENTER_BOTTOM, vec2(0.0, -28.0)).interactable(false).show(ui.ctx(), |ui| {
        Frame::popup(ui.style()).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
            ui.add(Label::new(text).extend());
        });
    });
}

/// What to say about files that are held over the window: a title, and a line below it.
/// The last says whether any of them can be used.
fn about_drop(files: &[PathBuf]) -> (String, String, bool) {
    const NAMES: usize = 3;
    if files.is_empty() {
        // A browser only tells once it is let go.
        return ("Drop to add this file".into(), String::new(), true);
    }
    let usable: Vec<&PathBuf> = files.iter().filter(|file| is_usable(file) || crate::zip::is_zip(file) || file.is_dir()).collect();
    let mails = usable.iter().filter(|file| crate::mail::is_mail(file)).count();
    let zips = usable.iter().filter(|file| crate::zip::is_zip(file)).count();
    let title = match usable.len() {
        0 => return ("This can't be added".into(), "Only PDFs, images, mails, zip files and folders".into(), false),
        1 if usable[0].is_dir() => "Drop to add what is in this folder".into(),
        1 if mails == 1 => "Drop to see what is in this mail".into(),
        1 if zips == 1 => "Drop to add what is in this zip file".into(),
        1 => "Drop to add this file".into(),
        n if usable.iter().any(|file| file.is_dir()) => format!("Drop to add these {n}"),
        n => format!("Drop to add {n} files"),
    };
    let mut names = usable.iter().take(NAMES).map(|file| file_name(file)).collect::<Vec<_>>().join(", ");
    if usable.len() > NAMES {
        names += &format!(" and {} more", usable.len() - NAMES);
    }
    (title, names, true)
}

/// Covers the window while files are held over it, to show that they can be dropped, and
/// the ways of working they can be dropped in. Gives the one they are over, if any.
pub fn show_drop(ui: &Ui, files: &[PathBuf], pointer: Option<Pos2>, modes: &[(&str, bool)]) -> Option<usize> {
    let (title, about, usable) = about_drop(files);
    let (look, window) = (look::look(ui), ui.ctx().content_rect());
    let colour = if usable { look.accent } else { look.soft };
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("drop")));
    painter.rect_filled(window, 0.0, look.board.gamma_multiply(0.94));
    let frame = window.shrink(20.0);
    painter.rect(frame, 0.0, colour.gamma_multiply(0.07), Stroke::new(1.0, colour.gamma_multiply(0.5)), egui::StrokeKind::Inside);
    look::corners(&painter, frame, 60.0, Stroke::new(5.0, colour));

    // An arrow into a tray.
    let middle = window.center();
    let at = |x: f32, y: f32| middle + vec2(x, y - 62.0);
    let line = Stroke::new(5.0, colour);
    if usable {
        painter.extend([
            egui::Shape::line(vec![at(0.0, -36.0), at(0.0, 14.0)], line),
            egui::Shape::line(vec![at(-18.0, -4.0), at(0.0, 14.0), at(18.0, -4.0)], line),
        ]);
    }
    painter.add(egui::Shape::line(vec![at(-40.0, 8.0), at(-40.0, 32.0), at(40.0, 32.0), at(40.0, 8.0)], line));
    let wide = (window.width() - 160.0).max(100.0);
    let text = |text: RichText, colour, top: f32| {
        let text = egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Truncate), wide, egui::TextStyle::Body);
        painter.galley(middle + vec2(-text.size().x / 2.0, top), text, colour);
    };
    text(look::bold(&title, 26.0).color(look.ink), look.ink, 0.0);
    text(RichText::new(about).size(15.0).color(look.soft), look.soft, 42.0);
    if !usable {
        return None;
    }
    // A tile for each way of working, in a row below.
    let (tile, gap) = (vec2(138.0, 84.0), 12.0);
    let row = tile.x * modes.len() as f32 + gap * (modes.len() as f32 - 1.0);
    let left = middle.x - row / 2.0;
    let mut over = None;
    for (at, &(name, now)) in modes.iter().enumerate() {
        let place = Rect::from_min_size(egui::pos2(left + at as f32 * (tile.x + gap), middle.y + 92.0), tile);
        let hovered = pointer.is_some_and(|pointer| place.contains(pointer));
        if hovered {
            over = Some(at);
        }
        let (fill, edge) = match hovered {
            true => (look.accent.gamma_multiply(0.25), Stroke::new(2.0, look.accent)),
            false => (look.panel, Stroke::new(1.0, if now { look.accent.gamma_multiply(0.6) } else { look.edge })),
        };
        painter.rect(place, 6.0, fill, edge, egui::StrokeKind::Inside);
        let name = egui::WidgetText::from(look::bold(name, 15.0)).into_galley(ui, None, tile.x - 12.0, egui::TextStyle::Body);
        painter.galley(place.center() - name.size() / 2.0 - vec2(0.0, if now { 8.0 } else { 0.0 }), name, look.ink);
        if now {
            let note = egui::WidgetText::from(RichText::new("Now").size(12.0)).into_galley(ui, None, tile.x, egui::TextStyle::Body);
            painter.galley(place.center() + vec2(-note.size().x / 2.0, 10.0), note, look.soft);
        }
    }
    let hint = "Drop on one of these to add it there, or anywhere else for the one you are in";
    text(RichText::new(hint).size(13.0).color(look.soft), look.soft, 92.0 + tile.y + 16.0);
    over
}

// --------------------------------------------------------------------- canvas

/// Where the preview is looking.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Sheet pixel in the middle.
    pub middle: Vec2,
    /// Screen pixels per sheet pixel, or nothing to fit the whole sheet.
    pub zoom: Option<f32>,
}

pub const WHOLE_SHEET: View = View { middle: Vec2::ZERO, zoom: None };

/// Width of two squares of the background pattern, in screen pixels.
const CHECKER: f32 = 16.0;
/// Height of the line of text below the sheet.
const STATUS: f32 = 30.0;
/// How far out to zoom, compared to fitting the whole sheet.
const FURTHEST: f32 = 0.2;
/// How much of the sheet always stays in view, in points.
const IN_VIEW: f32 = 60.0;

/// The part of the window that shows the sheet.
pub struct Canvas {
    pub space: Rect,
    pub response: Response,
    /// How much to keep free around the whole sheet.
    margin: f32,
    /// Whether dragging moves the sheet. It always does with Space or the middle button.
    pub drags: bool,
}

/// Where the sheet is drawn.
#[derive(Clone, Copy)]
pub struct Spot {
    pub centre: Pos2,
    /// Sheet pixel that ends up there.
    pub middle: Vec2,
    pub zoom: f32,
}

impl Spot {
    /// The place in the window of a sheet pixel.
    pub fn in_window(&self, pixel: Vec2, scale: f32) -> Pos2 {
        self.centre + (pixel - self.middle) * self.zoom / scale
    }

    /// The sheet pixel at a place in the window.
    pub fn on_sheet(&self, place: Pos2, scale: f32) -> Vec2 {
        self.middle + (place - self.centre) * scale / self.zoom
    }
}

impl Canvas {
    /// All the room there is, with a line for text below it. Gives the place for that
    /// too.
    pub fn board(ui: &mut Ui) -> (Self, Rect) {
        let whole = ui.available_rect_before_wrap();
        let mut space = whole;
        space.max.y -= STATUS;
        let response = ui.allocate_rect(space, Sense::click_and_drag());
        let look = look(ui);
        ui.painter().rect_filled(whole, 0.0, look.header);
        ui.painter().rect_filled(space, 0.0, look.board);
        let line = Stroke::new(1.0, look.line);
        ui.painter().hline(whole.x_range(), space.bottom(), line);
        let below = Rect::from_min_max(egui::pos2(whole.left(), space.bottom()), whole.max);
        (Self { space, response, margin: AROUND, drags: true }, below)
    }

    pub fn sized(ui: &mut Ui, size: Vec2) -> Self {
        let (space, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        Self { space, response, margin: 10.0, drags: true }
    }

    /// Only this part of the window, that is dragged along with the rest.
    pub fn part(&self, space: Rect) -> Self {
        Self { space, response: self.response.clone(), margin: self.margin, drags: self.drags }
    }

    /// How wide a whole sheet of this size is in the window, when it just fits.
    pub fn fit(&self, ui: &Ui, sheet: Vec2) -> f32 {
        let scale = ui.ctx().pixels_per_point();
        sheet.x * self.zoom_to_fit(scale, sheet) / scale
    }

    fn zoom_to_fit(&self, scale: f32, sheet: Vec2) -> f32 {
        let room = (self.space.size() * scale - Vec2::splat(2.0 * self.margin * scale)).max(Vec2::splat(20.0));
        (room.x / sheet.x).min(room.y / sheet.y)
    }

    /// The crop marks around this part of the sheet, given in sheet pixels, and its
    /// size.
    pub fn marks(&self, ui: &Ui, spot: Spot, artwork: Rect, about: &str) {
        let scale = ui.ctx().pixels_per_point();
        let place = |corner: Pos2| spot.in_window(corner.to_vec2(), scale);
        let area = Rect::from_min_max(place(artwork.min), place(artwork.max));
        let painter = ui.painter().with_clip_rect(self.space);
        let colour = look(ui).marks;
        look::crop_marks(&painter, area, colour);
        let text = format!("{}{about}", look::in_millimetres(artwork.size()));
        let text = painter.layout_no_wrap(text, egui::FontId::monospace(11.0), colour);
        // Between the marks below the sheet.
        if text.size().x + 24.0 < area.width() {
            painter.galley(area.right_bottom() + vec2(-10.0 - text.size().x, 10.0), text, colour);
        }
    }

    /// For when there is nothing to show.
    pub fn say(&self, ui: &Ui, text: &str) {
        let colour = ui.visuals().weak_text_color();
        let font = egui::FontId::proportional(16.0);
        ui.painter().text(self.space.center(), egui::Align2::CENTER_CENTER, text, font, colour);
    }

    pub fn held(&self, ui: &Ui, hold: Hold) -> bool {
        let ready = match hold {
            Hold::Key(_) => ui.memory(|m| m.focused().is_none()),
            Hold::Mouse(_) => self.response.is_pointer_button_down_on(),
        };
        ready && ui.input(|i| hold.is_held(i))
    }

    /// Whether this was pressed just now. Keys only count outside text fields.
    pub fn pressed(&self, ui: &Ui, hold: Hold) -> bool {
        let typing = ui.ctx().text_edit_focused();
        ui.input(|i| match hold {
            Hold::Key(wanted) => {
                !typing
                    && i.events.iter().any(|event| {
                        matches!(event, egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                            if *key == wanted && !modifiers.ctrl && !modifiers.alt && !modifiers.command)
                    })
            }
            Hold::Mouse(button) => self.response.contains_pointer() && i.pointer.button_pressed(button),
        })
    }

    /// How many notches the mouse wheel was turned up just now. With Ctrl it zooms.
    pub fn notches(&self, ui: &Ui) -> f32 {
        ui.input(|i| {
            if !i.pointer.hover_pos().is_some_and(|pointer| self.space.contains(pointer)) {
                return 0.0;
            }
            let turns = i.events.iter().filter_map(|event| match event {
                egui::Event::MouseWheel { unit, delta, modifiers, .. } if !modifiers.ctrl && !modifiers.command => {
                    // A touchpad counts in points.
                    Some(if *unit == egui::MouseWheelUnit::Point { delta.y / 50.0 } else { delta.y })
                }
                _ => None,
            });
            turns.sum()
        })
    }

    /// Whether the sheet is moved around with Space or the middle button.
    pub fn is_moving(&self, ui: &Ui) -> bool {
        ui.input(|i| i.key_down(egui::Key::Space) || i.pointer.middle_down())
    }

    /// Moves the view with the mouse. Zooms in until a sheet pixel is this many
    /// screen pixels. The wheel can be left for something else.
    pub fn look(&self, ui: &Ui, view: &mut View, sheet: Vec2, closest: f32, use_wheel: bool) -> Spot {
        let (space, response) = (self.space, &self.response);
        let scale = ui.ctx().pixels_per_point();
        let screen = space.size() * scale;
        let fit = self.zoom_to_fit(scale, sheet);
        let mut zoom = view.zoom.unwrap_or(fit);
        let mut middle = if view.zoom.is_some() { view.middle } else { sheet / 2.0 };

        if let Some(pointer) = response.hover_pos() {
            let (wheel, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let change = if use_wheel { (wheel * 0.006).exp() * pinch } else { pinch };
            if change != 1.0 {
                // Keep the spot under the pointer where it is.
                let off = (pointer - space.center()) * scale;
                let spot = middle + off / zoom;
                zoom = (zoom * change).clamp(fit * FURTHEST, closest.max(fit));
                middle = spot - off / zoom;
                view.zoom = Some(zoom);
            }
        }
        // Only the left button can be taken for something else.
        let other_button = !response.dragged_by(egui::PointerButton::Primary);
        if response.dragged() && (self.drags || self.is_moving(ui) || other_button) {
            middle -= response.drag_delta() * scale / zoom;
            view.zoom = Some(zoom);
            // Keep drawing without waiting for the next mouse message.
            ui.ctx().request_repaint_after(Duration::from_millis(4));
        }
        // The sheet can go past the edges, but never out of sight.
        let half = screen / zoom / 2.0;
        let keep = |v: f32, half: f32, size: f32| {
            let part = (IN_VIEW * scale / zoom).min(size).min(half);
            v.clamp(part - half, size + half - part)
        };
        middle = vec2(keep(middle.x, half.x, sheet.x), keep(middle.y, half.y, sheet.y));
        view.middle = middle;
        Spot { centre: space.center(), middle, zoom }
    }

    /// Something to press at the bottom of the picture.
    pub fn bar<R>(&self, ui: &Ui, show: impl FnOnce(&mut Ui) -> R) -> R {
        let area = egui::Area::new(egui::Id::unique("bar")).pivot(egui::Align2::CENTER_BOTTOM);
        let area = area.fixed_pos(self.space.center_bottom() - vec2(0.0, 16.0)).constrain_to(self.space);
        area.show(ui.ctx(), |ui| {
            let frame = Frame::popup(ui.style()).inner_margin(Margin::symmetric(14, 10));
            frame.show(ui, show).inner
        })
        .inner
    }

    /// Draws the pattern that shows which parts are empty. The painter only
    /// draws on the sheet.
    pub fn painter(&self, ui: &Ui, checkers: &mut Checkers, sheet: Vec2, spot: Spot) -> Painter {
        self.painter_on(ui, checkers, Rect::from_min_size(Pos2::ZERO, sheet), spot)
    }

    /// The same for only a part of the sheet, given in its pixels.
    pub fn painter_on(&self, ui: &Ui, checkers: &mut Checkers, part: Rect, spot: Spot) -> Painter {
        let scale = ui.ctx().pixels_per_point();
        let corner = spot.centre - spot.middle * spot.zoom / scale;
        let place = |pixel: Pos2| corner + pixel.to_vec2() * spot.zoom / scale;
        let area = Rect::from_min_max(place(part.min), place(part.max)).intersect(self.space);
        let painter = ui.painter().with_clip_rect(area);
        // The pattern moves along with the sheet.
        let squares = Rect::from_min_size(
            ((area.min - corner) * scale / CHECKER).to_pos2(),
            area.size() * scale / CHECKER,
        );
        painter.image(checkers.texture(ui), area, squares, Color32::WHITE);
        painter
    }

    pub fn show_cursor(&self, over: CursorIcon) {
        let cursor = if self.response.dragged() && (self.drags || over == CursorIcon::Grab) { CursorIcon::Grabbing } else { over };
        self.response.clone().on_hover_cursor(cursor);
    }
}

/// The pattern behind the sheet.
pub struct Checkers {
    pub backdrop: Backdrop,
    /// With the colours it was made of.
    texture: Option<([[u8; 3]; 2], TextureHandle)>,
}

impl Default for Checkers {
    fn default() -> Self {
        Self { backdrop: Settings::default().backdrop, texture: None }
    }
}

impl Checkers {
    /// Draws the pattern over an area of the window.
    pub fn fill(&mut self, ui: &Ui, area: Rect) {
        let squares = area.size() * ui.ctx().pixels_per_point() / CHECKER;
        ui.painter().image(self.texture(ui), area, Rect::from_min_size(Pos2::ZERO, squares), Color32::WHITE);
    }

    fn texture(&mut self, ui: &Ui) -> egui::TextureId {
        let colours = look::backdrop(self.backdrop);
        if self.texture.as_ref().is_none_or(|(made_of, _)| *made_of != colours) {
            let [a, b] = colours;
            let pattern = egui::ColorImage::from_rgb([2, 2], [a, b, b, a].as_flattened());
            let options =
                egui::TextureOptions { wrap_mode: egui::TextureWrapMode::Repeat, ..egui::TextureOptions::NEAREST };
            self.texture = Some((colours, ui.ctx().load_texture("checkers", pattern, options)));
        }
        self.texture.as_ref().expect("made above").1.id()
    }
}

/// The line of text below the sheet.
pub fn status_line(ui: &mut Ui, place: Rect, text: impl FnOnce(&mut Ui)) {
    let layout = Layout::left_to_right(Align::Center);
    ui.scope_builder(UiBuilder::new().max_rect(place.shrink2(vec2(12.0, 0.0))).layout(layout), text);
}

/// The buttons that put the view back, from right to left.
pub fn view_buttons(ui: &mut Ui, view: &mut View, sheet: Option<Vec2>) {
    if ui.button("100%").on_hover_text("Show every pixel").clicked() {
        if view.zoom.is_none()
            && let Some(size) = sheet
        {
            view.middle = size / 2.0;
        }
        view.zoom = Some(1.0);
    }
    if ui.button("Fit").on_hover_text("Show the whole sheet").clicked() {
        *view = WHOLE_SHEET;
    }
}

// ---------------------------------------------------------------------- small

pub fn hint(hold: Hold) -> String {
    match hold {
        Hold::Key(key) => format!("Or hold {}", key.name()),
        Hold::Mouse(_) => format!("Or hold the {} on the picture", hold.name().to_lowercase()),
    }
}

/// The button that matters most.
pub fn primary<'a>(ui: &Ui, text: &str) -> Button<'a> {
    let look = look(ui);
    Button::new(bold(text, 13.5).color(look.on_accent)).fill(look.accent).stroke(Stroke::new(1.0, look.accent))
}

/// The picture of a file, or an empty sheet while there is none.
fn draw_thumb(ui: &Ui, room: Rect, item: &Row, backdrop: Backdrop) {
    let look = look(ui);
    let size = match item.thumb {
        Some(thumb) => thumb.size() * (room.width() / thumb.size().x).min(room.height() / thumb.size().y),
        None => vec2(40.0, 28.0),
    };
    let place = Rect::from_center_size(room.center(), size);
    if let Some(thumb) = item.thumb {
        ui.painter().rect_filled(place, 0.0, look::flat_backdrop(backdrop));
        let whole = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
        ui.painter().image(thumb.texture(ui.ctx()).id(), place, whole, Color32::WHITE);
    }
    let line = Stroke::new(1.0, if item.chosen { look.accent } else { look.edge });
    ui.painter().rect_stroke(place, 0.0, line, egui::StrokeKind::Outside);
}

/// A thin bar along the bottom of a row.
fn draw_bar(ui: &Ui, row: Rect, part: f32) {
    let line = Rect::from_min_max(
        egui::pos2(row.left() + TEXT, row.bottom() - 5.0),
        egui::pos2(row.right() - 8.0, row.bottom() - 3.0),
    );
    let mut done = line;
    done.set_width(line.width() * part);
    ui.painter().rect_filled(line, 0.0, look(ui).edge);
    ui.painter().rect_filled(done, 0.0, look(ui).accent);
    ui.ctx().request_repaint_after(Duration::from_millis(16));
}

fn draw_check(ui: &Ui, middle: Pos2, colour: Color32) {
    let points = [vec2(-4.5, 0.0), vec2(-1.5, 3.0), vec2(4.5, -3.5)].map(|off| middle + off);
    ui.painter().add(egui::Shape::line(points.to_vec(), Stroke::new(1.5, colour)));
}

pub fn warning_colour(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(255, 150, 120) } else { Color32::from_rgb(176, 48, 24) }
}

pub fn good_colour(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(120, 210, 150) } else { Color32::from_rgb(22, 110, 62) }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

pub fn show_in_folder(file: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = Process::new("explorer").raw_arg(format!("/select,\"{}\"", file.display())).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_in_a_narrow_list_isnt_a_tall_column_of_letters() {
        let ctx = egui::Context::default();
        let made = ["Lucky tiger bleed.pdf", "Lucky tiger mask.pdf"].map(PathBuf::from).to_vec();
        for status in [Status::Waiting, Status::Saved(made)] {
            for wide in [107.0, 160.0, 240.0] {
                let mut high = 0.0;
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.set_width(wide);
                    ui.set_max_width(wide);
                    let row = Row { path: Path::new("C:/art/Lucky tiger.png"), status: &status, progress: None, chosen: false, ready: true, thumb: None };
                    high = draw_row(ui, &row, false, crate::settings::Settings::default().backdrop).0.rect.height();
                })
                .textures_delta
                .clear();
                assert!((40.0..100.0).contains(&high), "{high} at {wide}");
            }
        }
    }

    #[test]
    fn files_held_over_the_window_are_named() {
        let about = |files: &[&str]| about_drop(&files.iter().map(PathBuf::from).collect::<Vec<_>>());
        assert_eq!(about(&["a/cat.PDF"]), ("Drop to add this file".into(), "cat.PDF".into(), true));
        let many = about(&["1.png", "notes.txt", "2.pdf", "3.jpg", "4.tif", "5.png"]);
        assert_eq!(many, ("Drop to add 5 files".into(), "1.png, 2.pdf, 3.jpg and 2 more".into(), true));
        assert_eq!(about(&["logos.ZIP"]), ("Drop to add what is in this zip file".into(), "logos.ZIP".into(), true));
        assert_eq!(about(&["logos.zip", "1.png"]).0, "Drop to add 2 files");
        assert!(!about(&["notes.txt", "folder"]).2);
        assert!(about(&[]).2);
    }

    #[test]
    fn the_bar_keeps_moving_but_waits_for_the_step() {
        let mut progress = Progress::new("", 0.2, 0.6, 1.0).unwrap();
        let mut last = progress.part();
        assert!((0.2..0.21).contains(&last));
        for _ in 0..4 {
            progress.since -= Duration::from_millis(500);
            assert!(progress.part() > last && progress.part() < 0.6);
            last = progress.part();
        }
    }
}
