//! Pictures that show how the print should look, such as a photo of the garment from the
//! customer's mail, in a window of its own that can be moved anywhere, also outside the
//! program, such as beside it on a wide screen. Each picture goes with some files, and is
//! only there while one of them, or a file made from one, is on screen.

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};

use eframe::egui::{self, Button, ColorImage, Label, Rect, RichText, TextureHandle, TextureOptions, Ui, ViewportBuilder, ViewportId, pos2, vec2};

use crate::{ai_worker, parts::file_name, worker::unless_it_breaks};

/// The longest side a picture is shown with. Larger ones are made smaller first.
const LONGEST: u32 = 1600;

struct Shown {
    path: PathBuf,
    /// Nothing until it is open, or why it can't be.
    picture: Option<Result<TextureHandle, String>>,
    /// The files it goes with.
    files: Vec<PathBuf>,
    /// The window was closed while it was there.
    closed: bool,
    /// Not yet with any files, so it is there whatever is on screen: from a mail that is
    /// open, or was closed without bringing anything in.
    anywhere: bool,
}

pub struct References {
    pictures: Vec<Shown>,
    at: usize,
    /// Where the window was last, on the screen, so it opens there again.
    place: Option<Rect>,
    tell: Sender<(PathBuf, Result<ColorImage, String>)>,
    news: Receiver<(PathBuf, Result<ColorImage, String>)>,
}

/// Whether a file on screen is one of these, or made from one of them: a page or a piece
/// taken from one, or in the same folder with its name and more, as in "Logo (turned).png"
/// or "Logo (AI cleaned logo).png".
fn goes_with(on: &Path, files: &[PathBuf]) -> bool {
    let mut on = on.to_owned();
    for _ in 0..8 {
        if is_made_from(&on, files) {
            return true;
        }
        match crate::paste::taken_from(&on) {
            Some(from) => on = from,
            None => return false,
        }
    }
    false
}

fn is_made_from(on: &Path, files: &[PathBuf]) -> bool {
    let stem = |file: &Path| file.file_stem().map(|stem| stem.to_string_lossy().to_lowercase()).unwrap_or_default();
    let (own, folder) = (stem(on), on.parent());
    files.iter().any(|file| {
        let theirs = stem(file);
        file == on
            || file.parent() == folder
                && !theirs.is_empty()
                && own.strip_prefix(&theirs).is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '(', '-', '_']))
    })
}

impl References {
    pub fn new() -> Self {
        let (tell, news) = channel();
        Self { pictures: Vec::new(), at: 0, place: None, tell, news }
    }

    /// Shows these pictures with these files, the last one first. Without files it is
    /// there whatever is on screen, until it is given some.
    pub fn add(&mut self, ctx: &egui::Context, pictures: Vec<(PathBuf, Vec<PathBuf>)>) {
        for (file, files) in pictures {
            let at = match self.pictures.iter().position(|shown| shown.path == file) {
                Some(at) => at,
                None => {
                    let (tell, wake, path) = (self.tell.clone(), ctx.clone(), file.clone());
                    thread::spawn(move || {
                        let _ = tell.send((path.clone(), unless_it_breaks(|| small_picture(&path))));
                        wake.request_repaint();
                    });
                    self.pictures.push(Shown { path: file, picture: None, files: Vec::new(), closed: false, anywhere: true });
                    self.pictures.len() - 1
                }
            };
            let shown = &mut self.pictures[at];
            shown.anywhere = files.is_empty() && shown.files.is_empty();
            for file in files {
                if !shown.files.contains(&file) {
                    shown.files.push(file);
                }
            }
            shown.closed = false;
            self.at = at;
        }
    }

    /// The pictures that go with the file on screen, unless the window was closed.
    fn for_file(&self, on: Option<&Path>) -> Vec<usize> {
        let here = |shown: &Shown| shown.anywhere || on.is_some_and(|on| goes_with(on, &shown.files));
        (0..self.pictures.len()).filter(|&at| !self.pictures[at].closed && here(&self.pictures[at])).collect()
    }

    /// The window, where it was put last, if there are pictures for the file on screen.
    pub fn show(&mut self, ctx: &egui::Context, on: Option<&Path>) {
        while let Ok((path, picture)) = self.news.try_recv() {
            if let Some(shown) = self.pictures.iter_mut().find(|shown| shown.path == path) {
                let name = path.display().to_string();
                shown.picture = Some(picture.map(|picture| ctx.load_texture(name, picture, TextureOptions::LINEAR)));
            }
        }
        let here = self.for_file(on);
        let Some(&last) = here.last() else { return };
        if !here.contains(&self.at) {
            self.at = last;
        }
        let place = self.place.unwrap_or_else(|| first_place(ctx));
        let builder = ViewportBuilder::default()
            .with_title("Reference")
            .with_position(place.min)
            .with_inner_size(place.size())
            .with_min_inner_size(vec2(160.0, 140.0));
        let (open, place) = ctx.show_viewport_immediate(ViewportId::from_hash_of("reference pictures"), builder, |ui, _| {
            egui::CentralPanel::default().show(ui, |ui| self.pictures_ui(ui, &here));
            let (closed, inner, outer) =
                ui.ctx().input(|input| (input.viewport().close_requested(), input.viewport().inner_rect, input.viewport().outer_rect));
            let place = inner.zip(outer).map(|(inner, outer)| Rect::from_min_size(outer.min, inner.size()));
            (!closed, place)
        });
        self.place = place.or(self.place);
        // Closed, it stays away for these files until a picture is added for them again.
        if !open {
            for at in here {
                if let Some(shown) = self.pictures.get_mut(at) {
                    shown.closed = true;
                }
            }
        }
    }

    /// The picture, with a way to go to the others of this file and take it out.
    fn pictures_ui(&mut self, ui: &mut Ui, here: &[usize]) {
        let count = here.len();
        let number = here.iter().position(|&at| at == self.at).unwrap_or(0);
        let mut remove = false;
        ui.horizontal(|ui| {
            if count > 1 {
                if ui.add_enabled(number > 0, Button::new("‹").small()).on_hover_text("The one before").clicked() {
                    self.at = here[number - 1];
                }
                ui.label(RichText::new(format!("{} of {count}", number + 1)).small().weak());
                if ui.add_enabled(number + 1 < count, Button::new("›").small()).on_hover_text("The next one").clicked() {
                    self.at = here[number + 1];
                }
            }
            remove = ui.small_button("Remove").on_hover_text("Takes this picture out of the window").clicked();
            ui.add(Label::new(RichText::new(file_name(&self.pictures[self.at].path)).small().weak()).truncate());
        });
        ui.add_space(4.0);
        let room = ui.available_size().max(vec2(60.0, 60.0));
        match &self.pictures[self.at].picture {
            None => {
                ui.add_sized(room, egui::Spinner::new());
            }
            Some(Err(why)) => {
                ui.add_sized(room, Label::new(RichText::new(format!("Can't be shown: {why}")).weak()).wrap());
            }
            Some(Ok(texture)) => {
                let size = texture.size_vec2();
                let size = size * (room.x / size.x).min(room.y / size.y);
                ui.centered_and_justified(|ui| ui.add(egui::Image::new((texture.id(), size))));
            }
        }
        if remove {
            self.pictures.remove(self.at);
            self.at = 0;
        }
    }
}

/// Where the window opens the first time: just right of the program if the screen has room
/// for it there, so it covers nothing, and otherwise in the program's lower right corner.
fn first_place(ctx: &egui::Context) -> Rect {
    let size = vec2(380.0, 420.0);
    let (outer, screen) = ctx.input(|input| (input.viewport().outer_rect, input.viewport().monitor_size));
    let program = outer.unwrap_or_else(|| ctx.content_rect());
    let beside = pos2(program.right() + 8.0, program.top() + 60.0);
    let fits = screen.is_some_and(|screen| beside.x + size.x <= screen.x);
    let at = if fits { beside } else { program.right_bottom() - size - vec2(30.0, 40.0) };
    Rect::from_min_size(at, size)
}

/// The picture of a file, made small enough to show.
fn small_picture(file: &Path) -> Result<ColorImage, String> {
    let picture = ai_worker::pixels(file)?;
    let (w, h) = picture.dimensions();
    let longest = w.max(h).max(1);
    let picture = match longest > LONGEST {
        true => {
            let scale = f64::from(LONGEST) / f64::from(longest);
            let size = [w, h].map(|v| ((f64::from(v) * scale).round() as u32).max(1));
            image::imageops::resize(&picture, size[0], size[1], image::imageops::FilterType::Triangle)
        }
        false => picture,
    };
    let size = [picture.width() as usize, picture.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, picture.as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_shown_with_their_own_files() {
        let folder = std::env::temp_dir().join(format!("bleed-maker reference {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (shirt, sweater) = (folder.join("shirt.png"), folder.join("sweater.png"));
        image::RgbaImage::from_pixel(3200, 1600, image::Rgba([20, 30, 90, 255])).save(&shirt).unwrap();
        image::RgbaImage::from_pixel(200, 300, image::Rgba([20, 120, 40, 255])).save(&sweater).unwrap();
        let (logo, other) = (folder.join("Logo.pdf"), folder.join("Other.pdf"));
        let ctx = egui::Context::default();
        let mut references = References::new();
        references.add(&ctx, vec![(shirt.clone(), vec![logo.clone()]), (sweater.clone(), vec![other.clone()])]);
        references.add(&ctx, vec![(shirt.clone(), vec![logo.clone()])]);
        assert_eq!(references.pictures.len(), 2, "one that is there already is shown again");
        for _ in 0..500 {
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| references.show(ui.ctx(), Some(&logo)));
            if references.pictures.iter().all(|shown| shown.picture.is_some()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let size = |at: usize| references.pictures[at].picture.as_ref().unwrap().as_ref().unwrap().size();
        assert_eq!(size(0), [1600, 800], "made smaller");
        assert_eq!(size(1), [200, 300]);

        // Only with the files they go with, and those made from them.
        assert_eq!(references.for_file(Some(&logo)), [0]);
        assert_eq!(references.for_file(Some(&folder.join("Logo (AI cleaned logo).png"))), [0]);
        assert_eq!(references.for_file(Some(&folder.join("Logo page 2.pdf"))), [0]);
        assert_eq!(references.for_file(Some(&other)), [1]);
        assert!(references.for_file(Some(&folder.join("Logos.pdf"))).is_empty());
        assert!(references.for_file(Some(&folder.join("x").join("Logo.pdf"))).is_empty());
        assert!(references.for_file(None).is_empty());

        // From a mail that is open, it is there at once, and stays if nothing is brought in.
        let photo = folder.join("photo.png");
        image::RgbaImage::from_pixel(20, 20, image::Rgba([200, 30, 30, 255])).save(&photo).unwrap();
        references.add(&ctx, vec![(photo.clone(), Vec::new())]);
        assert_eq!(references.for_file(None), [2]);
        assert_eq!(references.for_file(Some(&other)), [1, 2]);
        // Once its files are brought in, only with them.
        references.add(&ctx, vec![(photo.clone(), vec![folder.join("Shirt.pdf")])]);
        assert!(references.for_file(None).is_empty());
        assert_eq!(references.for_file(Some(&folder.join("Shirt.pdf"))), [2]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
