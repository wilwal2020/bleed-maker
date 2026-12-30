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
    mail_background,
    mail_sum::{self, Field, Suggestion, Summary, Wish},
    parts::primary,
    paste::keep_file,
    settings::{Backdrop, Settings},
    transfer::{self, Transfer},
    worker::unless_it_breaks,
};

enum News {
    Read(PathBuf, Result<Mail, String>),
    /// Nothing if it can't be shown.
    Picture(PathBuf, usize, Option<Shown>),
    Summary(PathBuf, Result<Summary, String>),
}

/// Where the files of a mail go.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Where files are dropped now.
    Here,
    /// Single logo, each in the sizes the mail asks for, if any.
    Single(Vec<(PathBuf, Vec<Wish>)>),
    /// Add bleed.
    Bleed,
}

/// How far the summary of a mail is.
enum Summing {
    Off,
    NoKey,
    Waiting,
    Done(Summary),
    Failed(String),
}

/// A small picture of a part, and without its background if it has one.
struct Shown {
    plain: TextureHandle,
    /// Without the background, the file it is kept in, and how it is taken away.
    bare: Option<(TextureHandle, PathBuf)>,
}

impl Shown {
    fn new(ctx: &egui::Context, file: &Path, look: mail_background::Look) -> Self {
        let bare = look.bare.map(|bare| (bare.texture(ctx).clone(), file.to_owned()));
        Self { plain: look.plain.texture(ctx).clone(), bare }
    }

    /// The picture as the file is now.
    fn texture(&self) -> &TextureHandle {
        match &self.bare {
            Some((bare, file)) if mail_background::is_away(file) => bare,
            _ => &self.plain,
        }
    }
}

/// What was decided about a mail.
enum Done {
    Cancel,
    Bring(Target, Vec<usize>),
    /// What a suggestion brings in, which leaves the mail open for the other suggestions.
    Suggested(Target, Vec<usize>, usize),
    Summarise,
}

/// A mail whose parts are being chosen.
struct Open {
    file: PathBuf,
    mail: Mail,
    chosen: Vec<bool>,
    /// A picture of each part, once it is there, and nothing in it if it can't be shown.
    pictures: Vec<Option<Option<Shown>>>,
    /// Whether the pictures are still wanted.
    wanted: Arc<AtomicBool>,
    summing: Summing,
    /// The suggestions that were followed.
    followed: Vec<usize>,
    /// Parts to show as a reference beside the files that are brought in.
    refer: Vec<PathBuf>,
    /// Those that were just chosen, to show at once.
    refer_now: Vec<PathBuf>,
    /// The mail says that PMS 100 is white.
    says_white: bool,
    /// A download it tells of.
    transfer: Option<Transfer>,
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

/// Pictures in the text of mails that were left out when a mail was brought in, such as
/// the logos in signatures. They start unticked the next time. Kept by their contents.
struct LeftOut {
    /// Where they are kept. Nothing while testing.
    file: Option<PathBuf>,
    /// The latest last.
    pictures: Vec<u64>,
}

/// How many are remembered.
const MOST_LEFT_OUT: usize = 2000;

impl LeftOut {
    fn load() -> Self {
        if cfg!(test) {
            return Self { file: None, pictures: Vec::new() };
        }
        let file = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Bleed Maker").join("mail pictures left out.txt");
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let pictures = text.lines().filter_map(|line| u64::from_str_radix(line.trim(), 16).ok()).collect();
        Self { file: Some(file), pictures }
    }

    fn of(bytes: &[u8]) -> u64 {
        ((bytes.len() as u64) << 32) | u64::from(crate::ai_worker::crc32(bytes))
    }

    fn has(&self, bytes: &[u8]) -> bool {
        self.pictures.contains(&Self::of(bytes))
    }

    /// Learns from what was brought in: pictures in the text that were left out start
    /// unticked from now on, and those that were brought in don't.
    fn learn(&mut self, mail: &Mail, chosen: &[usize]) {
        let before = self.pictures.clone();
        for (at, part) in mail.parts.iter().enumerate().filter(|(_, part)| part.inline && is_image(Path::new(&part.name))) {
            let picture = Self::of(&part.bytes);
            self.pictures.retain(|known| *known != picture);
            if !chosen.contains(&at) {
                self.pictures.push(picture);
            }
        }
        let extra = self.pictures.len().saturating_sub(MOST_LEFT_OUT);
        self.pictures.drain(..extra);
        if self.pictures != before
            && let Some(file) = &self.file
        {
            let text: String = self.pictures.iter().map(|picture| format!("{picture:x}\n")).collect();
            let _ = file.parent().map(std::fs::create_dir_all);
            let _ = std::fs::write(file, text);
        }
    }
}

pub struct MailPick {
    left_out: LeftOut,
    tell: Sender<News>,
    news: Receiver<News>,
    ctx: egui::Context,
    waiting: VecDeque<Open>,
    /// How many mails are being read.
    pub reading: usize,
    /// Mails get a summary from Gemini.
    pub summarise: bool,
    /// Backgrounds are taken away as soon as they are found.
    no_background: bool,
    /// The tabs of the app, and whether each is the one that is open.
    pub tabs: Vec<(&'static str, bool)>,
    /// The tab that was clicked at the top of the mail.
    pub go_to: Option<usize>,
    /// Pictures of mails to show beside the work, as a reference, with the files of the
    /// mail they go with: none while the mail is open, as they are shown at once, and if
    /// it is closed without bringing anything in.
    pub references: Vec<(PathBuf, Vec<PathBuf>)>,
    /// Downloads that mails without files tell of, with what those mails are about.
    offers: VecDeque<(String, Transfer)>,
    /// Those whose page should be opened.
    pub wanted: Vec<Transfer>,
}

impl MailPick {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tell, news) = channel();
        Self { left_out: LeftOut::load(), tell, news, ctx: ctx.clone(), waiting: VecDeque::new(), reading: 0, summarise: false, no_background: false, tabs: Vec::new(), go_to: None, references: Vec::new(), offers: VecDeque::new(), wanted: Vec::new() }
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

    /// Whether backgrounds are taken away, also those that were found already.
    pub fn set_no_background(&mut self, away: bool) {
        if self.no_background == away {
            return;
        }
        self.no_background = away;
        for shown in self.waiting.iter().flat_map(|open| &open.pictures).flatten().flatten() {
            if let Some((_, file)) = &shown.bare {
                mail_background::take(file, away);
            }
        }
    }

    pub fn is_asking(&self) -> bool {
        !self.waiting.is_empty() || !self.offers.is_empty()
    }

    /// Files that are here already needn't be downloaded.
    pub fn has_come(&mut self, files: &[PathBuf]) {
        let names: Vec<String> = files.iter().map(|file| crate::parts::file_name(file)).collect();
        self.offers.retain(|(_, transfer)| !transfer.names.iter().any(|name| names.contains(name)));
    }

    /// Asks whether to open the page of a download.
    fn offer(&mut self, ui: &Ui) {
        let Some((subject, transfer)) = self.offers.front() else { return };
        let frame = Frame::new().fill(look(ui).panel).stroke(Stroke::new(1.0, look(ui).edge)).inner_margin(Margin::same(20));
        let shown = Modal::new(egui::Id::unique("transfer")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width((ui.ctx().content_rect().width() - 160.0).clamp(360.0, 520.0));
            ui.label(bold("This mail has a WeTransfer link", 19.0));
            if !subject.is_empty() {
                ui.add(egui::Label::new(RichText::new(format!("“{subject}”")).weak()).wrap());
            }
            ui.add_space(10.0);
            let about = about_transfer(transfer);
            if !about.is_empty() {
                ui.label(about);
            }
            let hint = "Download the files on the page that opens. They come in here by themselves once they are in your Downloads folder.";
            ui.add(egui::Label::new(RichText::new(hint).weak()).wrap());
            ui.add_space(14.0);
            let row = vec2(ui.available_width(), 36.0);
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                let open = ui.add(primary(ui, "Open download page").min_size(vec2(170.0, 36.0))).clicked();
                let cancel = ui.add(Button::new("Cancel").min_size(vec2(90.0, 36.0))).clicked();
                (open || cancel).then_some(open)
            })
            .inner
        });
        let done = if shown.should_close() { shown.inner.or(Some(false)) } else { shown.inner };
        if let Some(open) = done
            && let Some((_, transfer)) = self.offers.pop_front()
            && open
        {
            self.wanted.push(transfer);
        }
    }

    /// Problems with mails that couldn't be read.
    pub fn take(&mut self) -> Vec<String> {
        let mut problems = Vec::new();
        while let Ok(news) = self.news.try_recv() {
            match news {
                News::Read(file, read) => {
                    self.reading = self.reading.saturating_sub(1);
                    if let Ok(mail) = &read {
                        transfer::remember(mail);
                        // Pictures in the text are only logos then.
                        let is_empty = !mail.parts.iter().any(|part| can_be_used(&part.name) && !part.inline);
                        if let Some(found) = is_empty.then(|| transfer::find(&mail.text)).flatten() {
                            self.offers.push_back((mail.subject.trim().to_owned(), found));
                            continue;
                        }
                    }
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
                News::Summary(file, summary) => {
                    if let Some(open) = self.waiting.iter_mut().find(|open| open.file == file) {
                        open.summing = match summary {
                            Ok(summary) => Summing::Done(summary),
                            Err(why) => Summing::Failed(why),
                        };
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
        // So are pictures that were left out of mails before.
        let wanted = |part: &mail::Part| !part.inline || !attached && part.bytes.len() > 20_000 && !self.left_out.has(&part.bytes);
        let chosen = mail.parts.iter().zip(&usable).map(|(part, &usable)| usable && wanted(part)).collect();
        let wanted = Arc::new(AtomicBool::new(true));
        let mut parts: Vec<(usize, String, Vec<u8>)> =
            mail.parts.iter().enumerate().filter(|(at, _)| usable[*at]).map(|(at, part)| (at, part.name.clone(), part.bytes.clone())).collect();
        // The smallest first, so that a large one doesn't keep the others waiting.
        parts.sort_by_key(|(.., bytes)| bytes.len());
        let pictures = mail.parts.iter().map(|part| (!can_be_used(&part.name)).then_some(None)).collect();
        let (tell, ctx, keep_on, from, no_background) = (self.tell.clone(), self.ctx.clone(), wanted.clone(), file.clone(), self.no_background);
        thread::spawn(move || {
            for (at, name, bytes) in parts {
                if !keep_on.load(Ordering::Relaxed) {
                    return;
                }
                let picture = unless_it_breaks(|| shown(&ctx, &name, &bytes, no_background).ok_or(String::new())).ok();
                let _ = tell.send(News::Picture(from.clone(), at, picture));
                ctx.request_repaint();
            }
        });
        let mut open = Open { file, mail, chosen, pictures, wanted, summing: Summing::Off, followed: Vec::new(), refer: Vec::new(), refer_now: Vec::new(), says_white: false, transfer: None };
        open.transfer = transfer::find(&open.mail.text);
        open.says_white = says_pms_100_white(&open.mail.text);
        if self.summarise {
            self.summarise_mail(&mut open);
        }
        self.waiting.push_back(open);
    }

    /// Asks Gemini what the mail is about, if there is a key for it.
    fn summarise_mail(&self, open: &mut Open) {
        let Some(key) = crate::ai_key::saved() else {
            open.summing = Summing::NoKey;
            return;
        };
        open.summing = Summing::Waiting;
        let files: Vec<String> = open.mail.parts.iter().filter(|part| can_be_used(&part.name)).map(|part| part.name.clone()).collect();
        let mail = Mail { parts: Vec::new(), subject: open.mail.subject.clone(), from: open.mail.from.clone(), date: open.mail.date.clone(), text: open.mail.text.clone() };
        let (tell, ctx, file, wanted) = (self.tell.clone(), self.ctx.clone(), open.file.clone(), open.wanted.clone());
        thread::spawn(move || {
            let stop = crate::ai_http::Stop::default();
            let summary = unless_it_breaks(|| mail_sum::summarise(&mail, &files, &key, &stop));
            if wanted.load(Ordering::Relaxed) {
                let _ = tell.send(News::Summary(file, summary));
                ctx.request_repaint();
            }
        });
    }

    /// Asks what to bring in, and gives the files once that was decided, with where they go.
    pub fn show(&mut self, ui: &Ui, backdrop: Backdrop, settings: &mut Settings) -> (Vec<PathBuf>, Target) {
        let nothing = (Vec::new(), Target::Here);
        self.summarise = settings.mail_summary;
        let more = self.waiting.len().saturating_sub(1);
        if self.waiting.is_empty() {
            self.offer(ui);
        }
        let Some(open) = self.waiting.front_mut() else { return nothing };
        let room = ui.ctx().content_rect().size();
        let frame = Frame::new().fill(look(ui).panel).stroke(Stroke::new(1.0, look(ui).edge)).inner_margin(Margin::same(20));
        let shown = Modal::new(egui::Id::unique("mail")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width((room.x - 160.0).clamp(400.0, 780.0));
            open.show(ui, room.y - 280.0, more, backdrop, settings, &self.tabs, &mut self.go_to, &mut self.wanted)
        });
        self.set_no_background(settings.mail_no_background);
        if let Some(open) = self.waiting.front_mut() {
            self.references.extend(open.refer_now.drain(..).map(|picture| (picture, Vec::new())));
        }
        let done = match shown.inner {
            None if shown.should_close() => Some(Done::Cancel),
            done => done,
        };
        let (target, parts) = match done {
            None => return nothing,
            Some(Done::Summarise) => {
                if let Some(mut open) = self.waiting.pop_front() {
                    self.summarise_mail(&mut open);
                    self.waiting.push_front(open);
                }
                return nothing;
            }
            Some(Done::Cancel) => {
                self.waiting.pop_front();
                return nothing;
            }
            Some(Done::Bring(target, parts)) => (target, parts),
            Some(Done::Suggested(target, parts, number)) => {
                let Some(open) = self.waiting.front_mut() else { return nothing };
                open.followed.push(number);
                // Not brought in twice by Bring in.
                for &at in &parts {
                    open.chosen[at] = false;
                }
                let files = open.files(&parts);
                self.references.extend(open.refer.iter().map(|picture| (picture.clone(), files.clone())));
                // Closes once every suggestion was followed.
                if let Summing::Done(summary) = &open.summing
                    && open.followed.len() >= summary.suggestions(&open.names()).len()
                {
                    self.waiting.pop_front();
                }
                return (files, target);
            }
        };
        let Some(open) = self.waiting.pop_front() else { return nothing };
        self.left_out.learn(&open.mail, &parts);
        let files = open.files(&parts);
        self.references.extend(open.refer.iter().map(|picture| (picture.clone(), files.clone())));
        (files, target)
    }
}

/// Whether a mail says that PMS 100 is to be white, as in "pms100=hvit" or "PMS 100 er hvit".
fn says_pms_100_white(text: &str) -> bool {
    let text: String = text.to_lowercase().split_whitespace().collect();
    let text = text.replace("pantone", "pms").replace(':', "=").replace("=er", "=").replace("er", "=").replace("is", "=");
    ["pms100=hvit", "pms100=white", "pms100c=hvit", "pms100c=white", "pms100u=hvit", "pms100u=white"].iter().any(|said| text.contains(said))
}

/// A small picture of a part, without its background if it has one and that is wanted.
fn shown(ctx: &egui::Context, name: &str, bytes: &[u8], no_background: bool) -> Option<Shown> {
    if !is_mail(Path::new(name))
        && let Ok(file) = keep_file(name, bytes)
        && let Some(look) = mail_background::look_at(&file)
    {
        if no_background && look.bare.is_some() {
            mail_background::take(&file, true);
        }
        return Some(Shown::new(ctx, &file, look));
    }
    // A PDF of more pages shows its first one.
    picture_of(ctx, name, bytes).map(|plain| Shown { plain, bare: None })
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
        crate::pieces::show_pages(&file, false, |_, look| {
            found = look.map(|look| look.plain.texture(ctx).clone());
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

/// How many files there are to download, and the date that was written with them.
fn about_transfer(transfer: &Transfer) -> String {
    let date = transfer.date.as_ref().map(|date| format!("The date is {date}"));
    let about = (!transfer.about.is_empty()).then(|| transfer.about.clone());
    about.into_iter().chain(date).collect::<Vec<_>>().join(". ")
}

const PICTURE: Vec2 = vec2(146.0, 120.0);
const TILE: Vec2 = vec2(162.0, 212.0);

impl Open {
    fn files(&self, parts: &[usize]) -> Vec<PathBuf> {
        parts.iter().filter_map(|&at| self.mail.parts.get(at)).filter_map(|part| keep_file(&part.name, &part.bytes).ok()).collect()
    }

    /// The names of the files that can be brought in.
    fn names(&self) -> Vec<String> {
        self.mail.parts.iter().filter(|part| can_be_used(&part.name)).map(|part| part.name.clone()).collect()
    }

    /// The summary, the settings for it, and what could be done with the files.
    fn summary(&mut self, ui: &mut Ui, settings: &mut Settings) -> Option<Done> {
        let mut done = None;
        let look = look(ui);
        let frame = Frame::new().fill(look.row).stroke(Stroke::new(1.0, look.line)).inner_margin(Margin::same(12)).corner_radius(2.0);
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(bold("Summary", 15.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // Stays open while ticks are changed, until a click outside it.
                    let button = ui.button("What to show");
                    let popup = egui::Popup::menu(&button).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                    popup.show(|ui| {
                        ui.label(RichText::new("Show in the summary").weak());
                        for field in Field::ALL {
                            let mut on = !settings.mail_leaves_out.contains(&field);
                            if look::tick(ui, &mut on, field.name()).changed() {
                                settings.mail_leaves_out.retain(|left_out| *left_out != field);
                                if !on {
                                    settings.mail_leaves_out.push(field);
                                }
                            }
                        }
                        ui.separator();
                        look::tick(ui, &mut settings.mail_summary, "Summarise every mail")
                            .on_hover_text("Gemini reads the text of each mail that is dropped here, and tells what was ordered");
                    });
                    if let Summing::Done(summary) = &self.summing {
                        let wanted = |field| !settings.mail_leaves_out.contains(&field);
                        if ui.button("Copy").on_hover_text("Copy the summary as text").clicked() {
                            ui.ctx().copy_text(summary.text(wanted));
                        }
                    }
                });
            });
            ui.add_space(6.0);
            match &self.summing {
                Summing::Off => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Summaries are turned off.").weak());
                        if ui.button("Summarise this mail").clicked() {
                            done = Some(Done::Summarise);
                        }
                    });
                }
                Summing::NoKey => {
                    ui.label(RichText::new("Add a Google API key in the AI tab, and Gemini tells what each mail orders.").weak());
                }
                Summing::Waiting => {
                    ui.horizontal(|ui| {
                        ui.add(Spinner::new().size(14.0));
                        ui.label(RichText::new("Gemini is reading the mail…").weak());
                    });
                }
                Summing::Failed(why) => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(why).color(look.streak));
                        if ui.button("Try again").clicked() {
                            done = Some(Done::Summarise);
                        }
                    });
                }
                Summing::Done(summary) => {
                    let wanted = |field| !settings.mail_leaves_out.contains(&field);
                    let lines = summary.lines(wanted);
                    if lines.is_empty() {
                        ui.label(RichText::new("Nothing about an order was found in the text.").weak());
                    }
                    egui::Grid::new(egui::Id::unique("mail summary")).num_columns(2).spacing(vec2(14.0, 4.0)).show(ui, |ui| {
                        for (label, text) in lines {
                            ui.label(RichText::new(label).weak());
                            ui.add(egui::Label::new(text).wrap());
                            ui.end_row();
                        }
                    });
                    let suggestions = summary.suggestions(&self.names());
                    let named: Vec<String> = suggestions.iter().filter_map(|suggestion| suggestion.file().map(str::to_owned)).collect();
                    if !suggestions.is_empty() {
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            for (number, suggestion) in suggestions.into_iter().enumerate() {
                                let about = match &suggestion {
                                    Suggestion::Single { .. } => "Brings it in to Add bleed as a single logo, with these sizes",
                                    Suggestion::Bleed { .. } => "Brings it in to Add bleed",
                                };
                                let mut others = false;
                                let parts: Vec<usize> = match suggestion.file() {
                                    Some(name) => self.mail.parts.iter().position(|part| part.name == name).into_iter().collect(),
                                    None => {
                                        let chosen: Vec<usize> = (0..self.chosen.len()).filter(|&at| self.chosen[at]).collect();
                                        // Those that the mail says something else about aren't meant.
                                        let meant = |&at: &usize| !named.contains(&self.mail.parts[at].name);
                                        let rest: Vec<usize> = chosen.iter().copied().filter(meant).collect();
                                        others = !rest.is_empty() && rest.len() < chosen.len();
                                        if rest.is_empty() { chosen } else { rest }
                                    }
                                };
                                let followed = self.followed.contains(&number);
                                let text = if followed { format!("Brought in · {}", suggestion.text(others)) } else { format!("→  {}", suggestion.text(others)) };
                                let button = ui.add_enabled(!followed && !parts.is_empty(), Button::new(text));
                                if button.on_hover_text(about).on_disabled_hover_text("Brought in").clicked() {
                                    let target = match &suggestion {
                                        Suggestion::Single { sizes, .. } => Target::Single(self.in_sizes(&parts, |_| sizes.clone())),
                                        Suggestion::Bleed { .. } => Target::Bleed,
                                    };
                                    done = Some(Done::Suggested(target, parts, number));
                                }
                            }
                        });
                    }
                }
            }
        });
        done
    }

    /// The files of these parts, each with its sizes.
    fn in_sizes(&self, parts: &[usize], sizes: impl Fn(&str) -> Vec<Wish>) -> Vec<(PathBuf, Vec<Wish>)> {
        let parts = parts.iter().filter_map(|&at| self.mail.parts.get(at));
        parts.filter_map(|part| Some((keep_file(&part.name, &part.bytes).ok()?, sizes(&part.name)))).collect()
    }

    /// What the summary of the mail says could be done, once it is there.
    fn suggested(&self) -> Vec<Suggestion> {
        match &self.summing {
            Summing::Done(summary) => summary.suggestions(&self.names()),
            _ => Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show(&mut self, ui: &mut Ui, high: f32, more: usize, backdrop: Backdrop, settings: &mut Settings, tabs: &[(&str, bool)], go_to: &mut Option<usize>, wanted: &mut Vec<Transfer>) -> Option<Done> {
        let mut done = None;
        // Where Bring in puts the files, and it can be changed here.
        ui.horizontal(|ui| {
            ui.label(RichText::new("Bring in to").weak());
            for (at, &(name, open)) in tabs.iter().enumerate() {
                if ui.selectable_label(open, name).on_hover_text("Go to this tab").clicked() && !open {
                    *go_to = Some(at);
                }
            }
        });
        ui.add_space(8.0);
        ui.label(bold("What do you want to bring in?", 19.0));
        let subject = if self.mail.subject.trim().is_empty() { "A mail".to_owned() } else { format!("“{}”", self.mail.subject.trim()) };
        let from = if self.mail.from.trim().is_empty() { String::new() } else { format!(" from {}", self.mail.from.trim()) };
        let others = match more {
            0 => String::new(),
            1 => ". 1 more mail after this".into(),
            more => format!(". {more} more mails after this"),
        };
        ui.label(RichText::new(format!("{subject}{from}{others}")).weak());
        if let Some(transfer) = &self.transfer {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(format!("This mail has a WeTransfer link. {}", about_transfer(transfer)).trim());
                let hint = "Opens the page in your browser. The files come in here once they are in your Downloads folder";
                if ui.button("Open download page").on_hover_text(hint).clicked() {
                    wanted.push(transfer.clone());
                }
            });
        }
        if self.says_white {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("The mail says PMS 100 is white:");
                look::tick(ui, &mut settings.saving.pms_100_white, "PMS 100 is white")
                    .on_hover_text("PMS 100 comes out white instead of yellow. The same as in Settings, under Pantone colours");
            });
        }
        ui.add_space(10.0);
        let before = ui.cursor().top();
        if let Some(chosen) = self.summary(ui, settings) {
            done = Some(chosen);
        }
        ui.add_space(10.0);
        let high = high - (ui.cursor().top() - before);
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
                    let (clicked, refer) = tile(ui, part, usable[at], on, self.pictures[at].as_ref(), backdrop);
                    if clicked {
                        self.chosen[at] = !on;
                    }
                    if refer
                        && let Ok(file) = keep_file(&part.name, &part.bytes)
                        && !self.refer.contains(&file)
                    {
                        self.refer_now.push(file.clone());
                        self.refer.push(file);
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
            ui.add_space(10.0);
            look::tick(ui, &mut settings.mail_no_background, "Remove backgrounds")
                .on_hover_text("Takes away the background layer of each PDF that has one, as soon as the mail is opened. Pictures are left as they are");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let chosen: Vec<usize> = (0..self.chosen.len()).filter(|&at| self.chosen[at]).collect();
                let text = if count == 1 { "Bring in 1 file".into() } else { format!("Bring in {count} files") };
                let suggested = self.suggested();
                let mut about = "Brings them in to Add bleed as single logos, without alignment marks".to_owned();
                let sizes = chosen.iter().map(|&at| (&self.mail.parts[at].name, mail_sum::sizes_of(&suggested, &self.mail.parts[at].name)));
                let sizes: Vec<String> = sizes
                    .filter(|(_, sizes)| !sizes.is_empty())
                    .map(|(name, sizes)| format!("{name}: {}", mail_sum::and_list(&sizes.iter().map(|size| size.name()).collect::<Vec<_>>())))
                    .collect();
                if !sizes.is_empty() {
                    about = format!("{about}, in the sizes the mail asks for:\n{}", sizes.join("\n"));
                }
                // In Add bleed, most files of mails are single logos. Elsewhere they go to the tab.
                let in_bleed = tabs.first().is_some_and(|&(_, open)| open);
                let wide = vec2(140.0, 36.0);
                let (add, single) = if in_bleed {
                    let single = ui.add_enabled(count > 0, primary(ui, "Bring in as single logo").min_size(wide)).on_hover_text(&about).clicked();
                    let sorts = "Brings them in to Add bleed, which sorts them by their alignment marks";
                    (ui.add_enabled(count > 0, Button::new(&text).min_size(wide)).on_hover_text(sorts).clicked(), single)
                } else {
                    let add = ui.add_enabled(count > 0, primary(ui, &text).min_size(wide)).clicked();
                    (add, ui.add_enabled(count > 0, Button::new("As single logo").min_size(vec2(110.0, 36.0))).on_hover_text(&about).clicked())
                };
                let enter = count > 0 && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let close = if self.followed.is_empty() { "Cancel" } else { "Close" };
                let cancel = ui.add(Button::new(close).min_size(vec2(90.0, 36.0))).clicked();
                match () {
                    () if single || enter && in_bleed => {
                        let files = self.in_sizes(&chosen, |name| mail_sum::sizes_of(&suggested, name));
                        done = Some(Done::Bring(Target::Single(files), chosen));
                    }
                    () if add || enter => done = Some(Done::Bring(Target::Here, chosen)),
                    () if cancel => done = Some(Done::Cancel),
                    () => {}
                }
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

/// One part, to click. Tells whether it was, and whether it is to be shown as a reference.
fn tile(ui: &mut Ui, part: &mail::Part, usable: bool, on: bool, picture: Option<&Option<Shown>>, backdrop: Backdrop) -> (bool, bool) {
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
        Some(Some(shown)) => {
            let texture = shown.texture();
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
    // Under the picture, for a file with a background.
    if let Some(Some(Shown { bare: Some((_, file)), .. })) = picture {
        let row = Rect::from_center_size(egui::pos2(place.center().x, room.bottom() + 16.0), vec2(TILE.x - 16.0, 24.0));
        let gone = mail_background::is_away(file);
        let (text, about) = match gone {
            true => ("Bring background back", "Puts back what was behind the artwork"),
            false => ("Remove background", "Takes away what is behind the artwork"),
        };
        let button = Button::new(RichText::new(text).size(12.0)).min_size(row.size());
        // In a child, so that the next part isn't moved.
        let mut child = ui.new_child(UiBuilder::new().max_rect(row).layout(Layout::left_to_right(Align::Center)));
        if child.add(button).on_hover_text(about).clicked() {
            mail_background::take(file, !gone);
        }
    }
    let name = Rect::from_min_max(egui::pos2(place.left() + 10.0, place.bottom() - 32.0), place.max - vec2(10.0, 4.0));
    let mut ui = ui.new_child(UiBuilder::new().max_rect(name).layout(Layout::left_to_right(Align::Center)));
    ui.set_clip_rect(name);
    let mut ticked = on;
    if usable {
        look::tick(&mut ui, &mut ticked, &part.name);
    } else {
        ui.label(RichText::new(&part.name).weak());
    }
    let can_show = usable && matches!(picture, Some(Some(_)));
    let hover = if can_show { format!("{}\nRight-click to show it beside the files of this mail, as a reference", part.name) } else { part.name.clone() };
    let response = response.on_hover_text(hover);
    let response = if usable { response.on_hover_cursor(CursorIcon::PointingHand) } else { response };
    let mut refer = false;
    if can_show {
        response.context_menu(|ui| {
            if ui.button("Show as a reference").on_hover_text("In a window beside your work, such as a picture of how the print should look. It goes with the files you bring in from this mail").clicked() {
                refer = true;
                ui.close();
            }
        });
    }
    (usable && (response.clicked() || ticked != on), refer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_logos_come_in_with_the_sizes_of_the_mail() {
        let mut png = Vec::new();
        let picture = image::RgbaImage::from_pixel(8, 4, image::Rgba([20, 60, 200, 255]));
        picture.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let names = ["logo", "one", "two"].map(|name| format!("wished {name} {}.png", std::process::id()));
        let parts = names.iter().map(|name| mail::Part { name: name.clone(), bytes: png.clone(), inline: false }).collect();
        let order = |file: &str, width: f32| mail_sum::Order { file: file.into(), width: Some(width), ..Default::default() };
        let orders = vec![order(&names[0], 24.0), order(&names[0], 10.0), order("", 20.0)];
        let ctx = egui::Context::default();
        let mut pick = MailPick::new(&ctx);
        pick.open(PathBuf::from("order.eml"), Mail { parts, ..Mail::default() });
        pick.waiting[0].summing = Summing::Done(Summary { orders, ..Default::default() });
        pick.tabs = vec![("Add bleed", true), ("Touch-up", false)];
        let mut settings = Settings::default();
        let key = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 800.0)));
        let mut brought = None;
        for events in [vec![], vec![key]] {
            let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
            ctx.run_ui(input, |ui| {
                let (files, target) = pick.show(ui, settings.backdrop, &mut settings);
                if !files.is_empty() {
                    brought = Some((files, target));
                }
            }).textures_delta.clear();
        }
        let (files, target) = brought.expect("Enter brings them in");
        let Target::Single(sizes) = target else { panic!("not as single logos") };
        assert!(files.iter().eq(sizes.iter().map(|(file, _)| file)));
        let wide: Vec<Vec<f32>> = sizes.iter().map(|(_, sizes)| sizes.iter().filter_map(|size| size.width).collect()).collect();
        assert_eq!(wide, [vec![24.0, 10.0], vec![20.0], vec![20.0]]);
        files.iter().for_each(|file| crate::paste::throw_away(file));
    }

    #[test]
    fn a_mail_can_say_that_pms_100_is_white() {
        for text in ["trykkes i 3f og 5 f, pms100=hvit, skal på", "PMS 100 er hvit", "Pantone 100 C = white", "pms 100: hvit"] {
            assert!(says_pms_100_white(text), "{text}");
        }
        for text in ["pms 1000 = hvit", "pms 100 = gul", "Prøvde å se om jeg fant PMS, men nei..", "hvit tekst"] {
            assert!(!says_pms_100_white(text), "{text}");
        }
    }

    #[test]
    fn pictures_left_out_of_a_mail_start_unticked_next_time() {
        let part = |name: &str, bytes: &[u8], inline: bool| mail::Part { name: name.into(), bytes: bytes.to_vec(), inline };
        let signature = vec![7; 30_000];
        let logo = vec![9; 40_000];
        let mail = Mail { parts: vec![part("image001.png", &signature, true), part("image002.png", &logo, true)], ..Mail::default() };
        let ctx = egui::Context::default();
        let mut pick = MailPick::new(&ctx);
        pick.open(PathBuf::from("first.eml"), Mail { parts: mail.parts.clone(), ..Mail::default() });
        // With nothing attached, both large pictures in the text start ticked.
        assert_eq!(pick.waiting[0].chosen, vec![true, true]);
        // Only the logo is brought in.
        let open = pick.waiting.pop_front().unwrap();
        pick.left_out.learn(&open.mail, &[1]);
        pick.open(PathBuf::from("second.eml"), Mail { parts: mail.parts.clone(), ..Mail::default() });
        assert_eq!(pick.waiting[0].chosen, vec![false, true], "the signature starts unticked");
        // Brought in after all, it is ticked again the time after.
        let open = pick.waiting.pop_front().unwrap();
        pick.left_out.learn(&open.mail, &[0, 1]);
        pick.open(PathBuf::from("third.eml"), mail);
        assert_eq!(pick.waiting[0].chosen, vec![true, true]);
    }
}

