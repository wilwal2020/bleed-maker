//! Shows what is in a mail that was dropped on the window, and brings in what is chosen.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
};

use eframe::egui::{
    self, Align, Button, Color32, CursorIcon, Frame, Layout, Margin, Modal, Pos2, Rect, RichText, ScrollArea, Sense, Spinner, Stroke,
    StrokeKind, TextureHandle, Ui, UiBuilder, Vec2, vec2,
};

use crate::{
    image_file::{is_image, is_pdf},
    look::{self, bold, look},
    mail::{self, Mail, is_mail},
    parts::primary,
    paste::keep_file,
    settings::Backdrop,
    worker::unless_it_breaks,
};

enum News {
    Read(PathBuf, Result<Mail, String>),
    /// Nothing if it can't be shown.
    Picture(PathBuf, usize, Option<TextureHandle>),
}

/// A mail whose parts are being chosen.
struct Open {
    file: PathBuf,
    mail: Mail,
    chosen: Vec<bool>,
    /// A picture of each part, once it is there, and nothing in it if it can't be shown.
    pictures: Vec<Option<Option<TextureHandle>>>,
    /// Whether the pictures are still wanted.
    wanted: Arc<AtomicBool>,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.wanted.store(false, Ordering::Relaxed);
    }
}

/// What can be brought in.
fn can_be_used(name: &str) -> bool {
    let name = Path::new(name);
    is_image(name) || is_pdf(name) || is_mail(name)
}

pub struct MailPick {
    tell: Sender<News>,
    news: Receiver<News>,
    ctx: egui::Context,
    waiting: VecDeque<Open>,
    /// How many mails are being read.
    pub reading: usize,
}

impl MailPick {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tell, news) = channel();
        Self { tell, news, ctx: ctx.clone(), waiting: VecDeque::new(), reading: 0 }
    }

    /// Reads the mail, and asks what to bring in once it is read.
    pub fn look_into(&mut self, file: PathBuf) {
        self.reading += 1;
        let (tell, ctx) = (self.tell.clone(), self.ctx.clone());
        thread::spawn(move || {
            let read = unless_it_breaks(|| mail::read(&file));
            let _ = tell.send(News::Read(file, read));
            ctx.request_repaint();
        });
    }

    pub fn is_asking(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Problems with mails that couldn't be read.
    pub fn take(&mut self) -> Vec<String> {
        let mut problems = Vec::new();
        while let Ok(news) = self.news.try_recv() {
            match news {
                News::Read(file, read) => {
                    self.reading = self.reading.saturating_sub(1);
                    match read {
                        Ok(mail) if mail.parts.iter().any(|part| can_be_used(&part.name)) => self.open(file, mail),
                        Ok(mail) if mail.parts.is_empty() => problems.push("There is nothing attached to that mail".into()),
                        Ok(_) => problems.push("Nothing in that mail is a picture or a PDF".into()),
                        Err(why) => problems.push(why),
                    }
                }
                News::Picture(file, at, picture) => {
                    if let Some(open) = self.waiting.iter_mut().find(|open| open.file == file)
                        && let Some(slot) = open.pictures.get_mut(at)
                    {
                        *slot = Some(picture);
                    }
                }
            }
        }
        problems
    }

    fn open(&mut self, file: PathBuf, mail: Mail) {
        let usable: Vec<bool> = mail.parts.iter().map(|part| can_be_used(&part.name)).collect();
        // Pictures in the text are mostly signatures, unless there is nothing else.
        let attached = mail.parts.iter().zip(&usable).any(|(part, &usable)| usable && !part.inline);
        let chosen = mail.parts.iter().zip(&usable).map(|(part, &usable)| usable && (!part.inline || !attached && part.bytes.len() > 20_000)).collect();
        let wanted = Arc::new(AtomicBool::new(true));
        let parts: Vec<(usize, String, Vec<u8>)> =
            mail.parts.iter().enumerate().filter(|(at, _)| usable[*at]).map(|(at, part)| (at, part.name.clone(), part.bytes.clone())).collect();
        let pictures = mail.parts.iter().map(|part| (!can_be_used(&part.name)).then_some(None)).collect();
        let (tell, ctx, keep_on, from) = (self.tell.clone(), self.ctx.clone(), wanted.clone(), file.clone());
        thread::spawn(move || {
            for (at, name, bytes) in parts {
                if !keep_on.load(Ordering::Relaxed) {
                    return;
                }
                let picture = unless_it_breaks(|| picture_of(&ctx, &name, &bytes).ok_or(String::new())).ok();
                let _ = tell.send(News::Picture(from.clone(), at, picture));
                ctx.request_repaint();
            }
        });
        self.waiting.push_back(Open { file, mail, chosen, pictures, wanted });
    }

    /// Asks what to bring in, and gives the files once that was decided.
    pub fn show(&mut self, ui: &Ui, backdrop: Backdrop) -> Vec<PathBuf> {
        let more = self.waiting.len().saturating_sub(1);
        let Some(open) = self.waiting.front_mut() else { return Vec::new() };
        let room = ui.ctx().content_rect().size();
        let frame = Frame::new().fill(look(ui).panel).stroke(Stroke::new(1.0, look(ui).edge)).inner_margin(Margin::same(20));
        let shown = Modal::new(egui::Id::unique("mail")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width((room.x - 160.0).clamp(400.0, 780.0));
            open.show(ui, room.y - 280.0, more, backdrop)
        });
        let done = match shown.inner {
            None if shown.should_close() => Some(false),
            done => done,
        };
        let Some(bring) = done else { return Vec::new() };
        let Some(open) = self.waiting.pop_front() else { return Vec::new() };
        if !bring {
            return Vec::new();
        }
        let chosen = open.mail.parts.iter().zip(&open.chosen).filter(|(_, chosen)| **chosen);
        chosen.filter_map(|(part, _)| keep_file(&part.name, &part.bytes).ok()).collect()
    }
}

/// A small picture of a picture or the first page of a PDF.
fn picture_of(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<TextureHandle> {
    const SIDE: u32 = 240;
    if is_mail(Path::new(name)) {
        return None;
    }
    let file = keep_file(name, bytes).ok()?;
    if is_pdf(&file) {
        let mut found = None;
        crate::pieces::show_pages(&file, |_, thumb| {
            found = thumb.map(|thumb| thumb.texture(ctx).clone());
            false
        });
        return found;
    }
    let pixels = match image::load_from_memory(bytes) {
        Ok(picture) => picture.thumbnail(SIDE, SIDE).to_rgba8(),
        Err(_) => image::imageops::thumbnail(&crate::image_file::open_plain(&file).ok()?.to_screen(), SIDE, SIDE),
    };
    let size = [pixels.width() as usize, pixels.height() as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, pixels.as_raw());
    Some(ctx.load_texture(format!("mail {name}"), image, egui::TextureOptions::LINEAR))
}

const PICTURE: Vec2 = vec2(146.0, 120.0);
const TILE: Vec2 = vec2(162.0, 184.0);

impl Open {
    fn show(&mut self, ui: &mut Ui, high: f32, more: usize, backdrop: Backdrop) -> Option<bool> {
        let mut done = None;
        ui.label(bold("What do you want to bring in?", 19.0));
        let subject = if self.mail.subject.trim().is_empty() { "A mail".to_owned() } else { format!("“{}”", self.mail.subject.trim()) };
        let from = if self.mail.from.trim().is_empty() { String::new() } else { format!(" from {}", self.mail.from.trim()) };
        let others = match more {
            0 => String::new(),
            1 => ". 1 more mail after this".into(),
            more => format!(". {more} more mails after this"),
        };
        ui.label(RichText::new(format!("{subject}{from}{others}")).weak());
        ui.add_space(10.0);
        let usable: Vec<bool> = self.mail.parts.iter().map(|part| can_be_used(&part.name)).collect();
        ScrollArea::vertical().max_height(high.max(TILE.y)).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            // Attachments first, then pictures in the text, then what can't be used.
            let mut order: Vec<usize> = (0..self.mail.parts.len()).collect();
            order.sort_by_key(|&at| (!usable[at], self.mail.parts[at].inline));
            ui.horizontal_wrapped(|ui| {
                for at in order {
                    let part = &self.mail.parts[at];
                    let on = self.chosen[at];
                    if tile(ui, part, usable[at], on, self.pictures[at].as_ref(), backdrop) {
                        self.chosen[at] = !on;
                    }
                }
            });
        });
        ui.add_space(14.0);
        let row = vec2(ui.available_width(), 36.0);
        ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
            let count = self.chosen.iter().filter(|&&on| on).count();
            let all = usable.iter().filter(|&&on| on).count();
            if ui.add_enabled(count < all, Button::new("All")).clicked() {
                self.chosen = usable.clone();
            }
            if ui.add_enabled(count > 0, Button::new("None")).clicked() {
                self.chosen.iter_mut().for_each(|on| *on = false);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let text = if count == 1 { "Bring in 1 file".into() } else { format!("Bring in {count} files") };
                let add = ui.add_enabled(count > 0, primary(ui, &text).min_size(vec2(140.0, 36.0))).clicked();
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

fn size_text(bytes: usize) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{} kB", bytes / 1_000),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

/// One part, to click. Tells whether it was.
fn tile(ui: &mut Ui, part: &mail::Part, usable: bool, on: bool, picture: Option<&Option<TextureHandle>>, backdrop: Backdrop) -> bool {
    let sense = if usable { Sense::click() } else { Sense::hover() };
    let (place, response) = ui.allocate_exact_size(TILE, sense);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, usable, on, &part.name));
    let look = look(ui);
    let line = match () {
        () if on => Stroke::new(2.0, look.accent),
        () if usable && (response.hovered() || response.has_focus()) => Stroke::new(1.0, look.soft),
        () => Stroke::new(1.0, look.line),
    };
    ui.painter().rect(place, 2.0, if on { look.row } else { look.panel }, line, StrokeKind::Inside);
    let room = Rect::from_min_size(place.min + vec2((TILE.x - PICTURE.x) / 2.0, 10.0), PICTURE);
    let small = egui::FontId::proportional(12.0);
    match picture {
        Some(Some(texture)) => {
            let size = texture.size_vec2();
            let size = size * (room.width() / size.x).min(room.height() / size.y).min(1.0);
            let shown = Rect::from_center_size(room.center(), size);
            ui.painter().rect_filled(shown, 0.0, look::flat_backdrop(backdrop));
            let whole = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
            let fade = if on { Color32::WHITE } else { Color32::WHITE.gamma_multiply(0.55) };
            ui.painter().image(texture.id(), shown, whole, fade);
            ui.painter().rect_stroke(shown, 0.0, Stroke::new(1.0, look.edge), StrokeKind::Outside);
        }
        Some(None) => {
            let ending = Path::new(&part.name).extension().map(|ending| ending.to_string_lossy().to_uppercase()).unwrap_or_default();
            let text = if usable { "Can't be shown".to_owned() } else if ending.is_empty() { "File".to_owned() } else { ending };
            ui.painter().text(room.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(if usable { 12.0 } else { 20.0 }), look.soft);
        }
        None => {
            let middle = Rect::from_center_size(room.center(), vec2(18.0, 18.0));
            ui.put(middle, Spinner::new().size(18.0));
        }
    }
    let about = match () {
        () if !usable => "can't be opened here".to_owned(),
        () if part.inline => format!("in the text · {}", size_text(part.bytes.len())),
        () => size_text(part.bytes.len()),
    };
    let about_place = egui::pos2(place.center().x, place.bottom() - 44.0);
    ui.painter().text(about_place, egui::Align2::CENTER_CENTER, about, small, look.soft);
    let name = Rect::from_min_max(egui::pos2(place.left() + 10.0, place.bottom() - 32.0), place.max - vec2(10.0, 4.0));
    let mut ui = ui.new_child(UiBuilder::new().max_rect(name).layout(Layout::left_to_right(Align::Center)));
    ui.set_clip_rect(name);
    let mut ticked = on;
    if usable {
        look::tick(&mut ui, &mut ticked, &part.name);
    } else {
        ui.label(RichText::new(&part.name).weak());
    }
    let response = response.on_hover_text(&part.name);
    let response = if usable { response.on_hover_cursor(CursorIcon::PointingHand) } else { response };
    usable && (response.clicked() || ticked != on)
}
