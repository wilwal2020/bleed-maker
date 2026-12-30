//! Looks into PDFs before they are added. Those with more pages ask which of them to add, and
//! every page then becomes a file of its own.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Button, Color32, CursorIcon, Frame, Layout, Margin, Modal, Pos2, Rect, RichText, ScrollArea, Sense, Spinner, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, vec2,
};

use crate::{
    Mode,
    image_file::is_pdf,
    large,
    large_pick::{Done, Found, LargePick},
    mail_background::{self, Look},
    mail_sum::Wish,
    look::{self, bold, look},
    parts::{file_name, primary},
    pieces,
    settings::Backdrop,
    thumb::Thumb,
    worker::unless_it_breaks,
    zip,
};

/// Where files go: a mode, and for single logos the sizes a mail asked for each, if any.
#[derive(Clone)]
pub struct To {
    pub mode: Mode,
    pub sizes: Vec<(PathBuf, Vec<Wish>)>,
    /// Backgrounds of pages can be taken away on the way in, as those of other files in mails.
    pub from_mail: bool,
}

impl To {
    /// The sizes that were asked for this file.
    pub fn sizes_of(&self, file: &Path) -> Vec<Wish> {
        self.sizes.iter().find(|(other, _)| other == file).map(|(_, sizes)| sizes.clone()).unwrap_or_default()
    }
}

/// What can happen to files that are brought in.
pub enum Ready {
    Add(Vec<PathBuf>, To),
    /// What was in zip files, and whether those came from a mail.
    Unzipped(Vec<PathBuf>, bool),
    Problem(String),
}

enum News {
    /// Files that can be added right away, and PDFs with this many pages.
    Counted { files: Vec<PathBuf>, many: Vec<(PathBuf, u32)>, to: To, small: Option<Found> },
    Unzipped(Vec<PathBuf>, Vec<String>, bool),
    /// Large sheets.
    Made(Result<Vec<PathBuf>, String>, To),
    /// Nothing if it can't be drawn.
    Page(PathBuf, u32, Option<Look>),
    Taken(Result<Vec<PathBuf>, String>, To),
}

/// A PDF whose pages are being chosen.
struct Chooser {
    file: PathBuf,
    to: To,
    count: u32,
    chosen: BTreeSet<u32>,
    /// A picture of each page that was drawn.
    looks: BTreeMap<u32, Option<Look>>,
    /// Whether the pictures are still wanted, once that was started.
    open: Option<Arc<AtomicBool>>,
}

impl Drop for Chooser {
    fn drop(&mut self) {
        self.open.iter().for_each(|open| open.store(false, Ordering::Relaxed));
    }
}

pub struct Pages {
    tell: Sender<News>,
    news: Receiver<News>,
    ctx: egui::Context,
    waiting: VecDeque<Chooser>,
    large: LargePick,
    /// What was decided in a window, to pass on.
    ready: Vec<Ready>,
    /// How many are being looked into or taken out.
    pub busy: usize,
    /// When that started.
    since: Instant,
}

impl Pages {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tell, news) = channel();
        Self { tell, news, ctx: ctx.clone(), waiting: VecDeque::new(), large: LargePick::default(), ready: Vec::new(), busy: 0, since: Instant::now() }
    }

    /// Does this next to the window, and tells what came out.
    fn start(&mut self, work: impl FnOnce(&Sender<News>) -> Option<News> + Send + 'static) {
        let (tell, ctx) = (self.tell.clone(), self.ctx.clone());
        thread::spawn(move || {
            if let Some(news) = work(&tell) {
                let _ = tell.send(news);
            }
            ctx.request_repaint();
        });
    }

    fn begin(&mut self) {
        if self.busy == 0 {
            self.since = Instant::now();
        }
        self.busy += 1;
    }

    /// Whether files are being read for so long that it should be told.
    pub fn is_slow(&self) -> bool {
        const LONG: Duration = Duration::from_millis(700);
        if self.busy > 0 {
            self.ctx.request_repaint_after(LONG);
        }
        self.busy > 0 && !self.is_asking() && self.since.elapsed() > LONG
    }

    /// Takes out what is in zip files.
    pub fn unzip(&mut self, zips: Vec<PathBuf>, from_mail: bool) {
        self.begin();
        self.start(move |_| {
            let (mut files, mut problems) = (Vec::new(), Vec::new());
            for file in zips {
                match unless_it_breaks(|| zip::take_out(&file)) {
                    Ok(inside) => files.extend(inside),
                    Err(why) => problems.push(why),
                }
            }
            Some(News::Unzipped(files, problems, from_mail))
        });
    }

    /// Looks into files before they are added to this mode.
    pub fn look_into(&mut self, files: Vec<PathBuf>, to: To) {
        self.begin();
        self.start(move |_| {
            let count = |file: &Path| if is_pdf(file) { pieces::count_pages(file) } else { 1 };
            let counted = files.into_iter().map(|file| (count(&file), file));
            let (many, files): (Vec<_>, Vec<_>) = counted.partition(|(count, _)| *count > 1);
            let many = many.into_iter().map(|(count, file)| (file, count)).collect();
            let mut files: Vec<PathBuf> = files.into_iter().map(|(_, file)| file).collect();
            let small = if to.mode == Mode::Bleed { take_small(&mut files) } else { None };
            Some(News::Counted { files, many, to, small })
        });
    }

    /// What is finished.
    pub fn take(&mut self) -> Vec<Ready> {
        let mut ready = std::mem::take(&mut self.ready);
        while let Ok(news) = self.news.try_recv() {
            match news {
                News::Counted { files, many, to, small } => {
                    self.busy -= 1;
                    if let Some(found) = small {
                        self.large.ask(found, to.clone());
                    }
                    if !files.is_empty() {
                        ready.push(Ready::Add(files, to.clone()));
                    }
                    let chooser = |(file, count)| {
                        Chooser { file, to: to.clone(), count, chosen: (1..=count).collect(), looks: BTreeMap::new(), open: None }
                    };
                    self.waiting.extend(many.into_iter().map(chooser));
                }
                News::Unzipped(files, problems, from_mail) => {
                    self.busy -= 1;
                    ready.extend(problems.into_iter().map(Ready::Problem));
                    if !files.is_empty() {
                        ready.push(Ready::Unzipped(files, from_mail));
                    }
                }
                News::Made(made, to) => {
                    self.busy -= 1;
                    self.large.made(made.as_ref().err().cloned());
                    ready.extend(made.ok().map(|files| Ready::Add(files, to)));
                }
                News::Page(file, page, look) => {
                    if let Some(chooser) = self.waiting.front_mut().filter(|chooser| chooser.file == file) {
                        chooser.looks.insert(page, look);
                    }
                }
                News::Taken(made, to) => {
                    self.busy -= 1;
                    ready.push(match made {
                        Ok(files) => Ready::Add(files, to),
                        Err(why) => Ready::Problem(why),
                    });
                }
            }
        }
        if let Some(chooser) = self.waiting.front_mut().filter(|chooser| chooser.open.is_none()) {
            let (open, file, bare) = (Arc::new(AtomicBool::new(true)), chooser.file.clone(), chooser.to.from_mail);
            chooser.open = Some(open.clone());
            let ctx = self.ctx.clone();
            self.start(move |tell| {
                pieces::show_pages(&file, bare, |page, look| {
                    let _ = tell.send(News::Page(file.clone(), page, look));
                    ctx.request_repaint();
                    open.load(Ordering::Relaxed)
                });
                None
            });
        }
        ready
    }

    pub fn is_asking(&self) -> bool {
        !self.waiting.is_empty() || self.large.is_asking()
    }

    /// Asks which pages to add, if there is something to ask. `no_background` is whether those
    /// of mails lose their background, which can be changed here.
    pub fn show(&mut self, ui: &Ui, backdrop: Backdrop, no_background: &mut bool) {
        let more = self.waiting.len().saturating_sub(1);
        let Some(chooser) = self.waiting.front_mut() else {
            self.show_large(ui, backdrop);
            return;
        };
        let room = ui.ctx().content_rect().size();
        let frame = Frame::new().fill(look(ui).panel).stroke(Stroke::new(1.0, look(ui).edge)).inner_margin(Margin::same(20));
        let shown = Modal::new(egui::Id::unique("pages")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width((room.x - 160.0).clamp(400.0, 780.0));
            chooser.show(ui, room.y - 260.0, more, backdrop, no_background)
        });
        let done = match shown.inner {
            None if shown.should_close() => Some(false),
            done => done,
        };
        if let Some(add) = done
            && let Some(chooser) = self.waiting.pop_front()
            && add
        {
            let (file, mut to) = (chooser.file.clone(), chooser.to.clone());
            let pages: Vec<u32> = chooser.chosen.iter().copied().collect();
            self.busy += 1;
            // Those that were seen to have none needn't be looked at again.
            let has_none = |page: &u32| chooser.looks.get(page).is_some_and(|look| look.as_ref().is_some_and(|look| look.bare.is_none()));
            let bare: Vec<bool> = pages.iter().map(|page| to.from_mail && *no_background && !has_none(page)).collect();
            self.start(move |_| {
                let made = unless_it_breaks(|| pieces::take_pages(&file, &pages));
                for (file, _) in made.iter().flatten().zip(bare).filter(|(_, bare)| *bare) {
                    // It comes in as it is if that doesn't work.
                    let _ = unless_it_breaks(|| {
                        mail_background::find_and_take(file);
                        Ok(())
                    });
                }
                // Every page is wanted in the sizes of the PDF it is from.
                let sizes = to.sizes_of(&file);
                to.sizes = made.iter().flatten().map(|page| (page.clone(), sizes.clone())).collect();
                Some(News::Taken(made, to))
            });
        }
    }
}

impl Pages {
    /// Asks how small sheets go on large ones, if there are any.
    fn show_large(&mut self, ui: &Ui, backdrop: Backdrop) {
        match self.large.show(ui, backdrop) {
            None | Some(Done::Cancel) => {}
            Some(Done::Plain(files, to)) => {
                self.ready.push(Ready::Add(files, to));
                self.ctx.request_repaint();
            }
            Some(Done::Make(pairs, folder, to)) => {
                self.busy += 1;
                self.start(move |_| {
                    let mut made: Vec<PathBuf> = Vec::new();
                    for pair in pairs {
                        match unless_it_breaks(|| large::make(&pair, &folder)) {
                            Ok(file) => made.push(file),
                            Err(why) => {
                                // All of them or none.
                                made.iter().for_each(|file| _ = std::fs::remove_file(file));
                                return Some(News::Made(Err(why), to));
                            }
                        }
                    }
                    Some(News::Made(Ok(made), to))
                });
            }
        }
    }
}

/// Takes small sheets out of these files, if how many are needed is written on any of them,
/// with the large sheets among them that are ready to print.
fn take_small(files: &mut Vec<PathBuf>) -> Option<Found> {
    let look = |file: &PathBuf| unless_it_breaks(|| large::look_at(file)).ok();
    let small: Vec<large::Small> = files.iter().filter(|file| large::may_be_small(file)).filter_map(look).collect();
    if small.iter().all(|small| small.count.is_none()) {
        return None;
    }
    files.retain(|file| small.iter().all(|small| small.file != *file));
    let ready: Vec<PathBuf> = files.iter().filter(|file| unless_it_breaks(|| Ok(large::is_ready(file))).unwrap_or(false)).cloned().collect();
    files.retain(|file| !ready.contains(file));
    Some(Found { small, ready })
}

/// Room for the picture of a page, and for that with its number.
const PICTURE: Vec2 = vec2(146.0, 140.0);
const TILE: Vec2 = vec2(162.0, 184.0);

impl Chooser {
    /// Gives whether to add the chosen pages, once that was decided.
    fn show(&mut self, ui: &mut Ui, high: f32, more: usize, backdrop: Backdrop, no_background: &mut bool) -> Option<bool> {
        let mut done = None;
        ui.label(bold("Which pages do you want to add?", 19.0));
        let others = match more {
            0 => String::new(),
            1 => ". 1 more PDF after this".into(),
            more => format!(". {more} more PDFs after this"),
        };
        ui.label(RichText::new(format!("{} has {} pages{others}", file_name(&self.file), self.count)).weak());
        ui.add_space(10.0);
        let high = if self.to.from_mail { high - 34.0 } else { high };
        ScrollArea::vertical().max_height(high.max(TILE.y)).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            ui.horizontal_wrapped(|ui| {
                for page in 1..=self.count {
                    let on = self.chosen.contains(&page);
                    let look = self.looks.get(&page).map(Option::as_ref);
                    // As it will be brought in.
                    let thumb = look.map(|look| look.map(|look| look.bare.as_ref().filter(|_| *no_background).unwrap_or(&look.plain)));
                    if tile(ui, page, on, thumb, backdrop) {
                        if on { self.chosen.remove(&page) } else { self.chosen.insert(page) };
                    }
                }
            });
        });
        ui.add_space(14.0);
        if self.to.from_mail {
            look::tick(ui, no_background, "Remove backgrounds")
                .on_hover_text("Takes away the background layer of each page that has one. The same as for the other files in mails");
            ui.add_space(8.0);
        }
        let row = vec2(ui.available_width(), 36.0);
        ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
            let count = self.chosen.len();
            if ui.add_enabled(count < self.count as usize, Button::new("All")).clicked() {
                self.chosen = (1..=self.count).collect();
            }
            if ui.add_enabled(count > 0, Button::new("None")).clicked() {
                self.chosen.clear();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let text = if count == 1 { "Add 1 page".into() } else { format!("Add {count} pages") };
                let add = ui.add_enabled(count > 0, primary(ui, &text).min_size(vec2(130.0, 36.0))).clicked();
                let enter = count > 0 && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let cancel = ui.add(Button::new("Cancel").min_size(vec2(90.0, 36.0))).clicked();
                done = match () {
                    () if add || enter => Some(true),
                    () if cancel => Some(false),
                    () => None,
                };
            });
        });
        done
    }
}

/// One page, to click. Tells whether it was.
fn tile(ui: &mut Ui, page: u32, on: bool, thumb: Option<Option<&Thumb>>, backdrop: Backdrop) -> bool {
    let (place, response) = ui.allocate_exact_size(TILE, Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, format!("Page {page}")));
    let look = look(ui);
    let line = match () {
        () if on => Stroke::new(2.0, look.accent),
        () if response.hovered() || response.has_focus() => Stroke::new(1.0, look.soft),
        () => Stroke::new(1.0, look.line),
    };
    ui.painter().rect(place, 2.0, if on { look.row } else { look.panel }, line, StrokeKind::Inside);
    let room = Rect::from_min_size(place.min + vec2((TILE.x - PICTURE.x) / 2.0, 10.0), PICTURE);
    match thumb {
        Some(Some(thumb)) => {
            let size = thumb.size() * (room.width() / thumb.size().x).min(room.height() / thumb.size().y);
            let sheet = Rect::from_center_size(room.center(), size);
            ui.painter().rect_filled(sheet, 0.0, look::flat_backdrop(backdrop));
            let whole = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
            let fade = if on { Color32::WHITE } else { Color32::WHITE.gamma_multiply(0.55) };
            ui.painter().image(thumb.texture(ui.ctx()).id(), sheet, whole, fade);
            ui.painter().rect_stroke(sheet, 0.0, Stroke::new(1.0, look.edge), StrokeKind::Outside);
        }
        Some(None) => {
            let font = egui::FontId::proportional(12.0);
            ui.painter().text(room.center(), egui::Align2::CENTER_CENTER, "Can't be shown", font, look.soft);
        }
        None => {
            let middle = Rect::from_center_size(room.center(), vec2(18.0, 18.0));
            ui.put(middle, Spinner::new().size(18.0));
        }
    }
    let name = Rect::from_min_max(egui::pos2(place.left() + 10.0, place.bottom() - 30.0), place.max - vec2(10.0, 4.0));
    let mut ui = ui.new_child(UiBuilder::new().max_rect(name).layout(Layout::left_to_right(Align::Center)));
    let mut ticked = on;
    look::tick(&mut ui, &mut ticked, &format!("Page {page}"));
    // The box itself can be clicked as well as the tile.
    response.on_hover_cursor(CursorIcon::PointingHand).clicked() || ticked != on
}
