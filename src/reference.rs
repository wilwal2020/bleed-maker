//! Pictures that show how the print should look, such as a photo of the garment from the
//! customer's mail, in a window that can be moved anywhere over the work.

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};

use eframe::egui::{self, Button, ColorImage, Label, RichText, TextureHandle, TextureOptions, vec2};

use crate::{ai_worker, parts::file_name, worker::unless_it_breaks};

/// The longest side a picture is shown with. Larger ones are made smaller first.
const LONGEST: u32 = 1600;

struct Shown {
    path: PathBuf,
    /// Nothing until it is open, or why it can't be.
    picture: Option<Result<TextureHandle, String>>,
}

pub struct References {
    pictures: Vec<Shown>,
    at: usize,
    open: bool,
    tell: Sender<(PathBuf, Result<ColorImage, String>)>,
    news: Receiver<(PathBuf, Result<ColorImage, String>)>,
}

impl References {
    pub fn new() -> Self {
        let (tell, news) = channel();
        Self { pictures: Vec::new(), at: 0, open: false, tell, news }
    }

    /// Shows these, the last one first.
    pub fn add(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) {
        for file in files {
            match self.pictures.iter().position(|shown| shown.path == file) {
                Some(at) => self.at = at,
                None => {
                    let (tell, wake, path) = (self.tell.clone(), ctx.clone(), file.clone());
                    thread::spawn(move || {
                        let _ = tell.send((path.clone(), unless_it_breaks(|| small_picture(&path))));
                        wake.request_repaint();
                    });
                    self.pictures.push(Shown { path: file, picture: None });
                    self.at = self.pictures.len() - 1;
                }
            }
            self.open = true;
        }
    }

    pub fn is_open(&self) -> bool {
        self.open && !self.pictures.is_empty()
    }

    /// The window, where it was put last, if it is open.
    pub fn show(&mut self, ctx: &egui::Context) {
        while let Ok((path, picture)) = self.news.try_recv() {
            if let Some(shown) = self.pictures.iter_mut().find(|shown| shown.path == path) {
                let name = path.display().to_string();
                shown.picture = Some(picture.map(|picture| ctx.load_texture(name, picture, TextureOptions::LINEAR)));
            }
        }
        if !self.is_open() {
            return;
        }
        self.at = self.at.min(self.pictures.len() - 1);
        let count = self.pictures.len();
        let mut open = true;
        let mut remove = false;
        let room = ctx.content_rect();
        egui::Window::new("Reference")
            .id(egui::Id::unique("reference pictures"))
            .open(&mut open)
            .default_size(vec2(340.0, 340.0))
            .default_pos(room.right_bottom() - vec2(380.0, 420.0))
            .resizable(true)
            .collapsible(true)
            .constrain(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if count > 1 {
                        if ui.add_enabled(self.at > 0, Button::new("‹").small()).on_hover_text("The one before").clicked() {
                            self.at -= 1;
                        }
                        ui.label(RichText::new(format!("{} of {count}", self.at + 1)).small().weak());
                        if ui.add_enabled(self.at + 1 < count, Button::new("›").small()).on_hover_text("The next one").clicked() {
                            self.at += 1;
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
            });
        if remove {
            self.pictures.remove(self.at);
        }
        self.open = open;
    }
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
    fn pictures_are_shown_in_a_window_that_can_be_closed() {
        let folder = std::env::temp_dir().join(format!("bleed-maker reference {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (shirt, sweater) = (folder.join("shirt.png"), folder.join("sweater.png"));
        image::RgbaImage::from_pixel(3200, 1600, image::Rgba([20, 30, 90, 255])).save(&shirt).unwrap();
        image::RgbaImage::from_pixel(200, 300, image::Rgba([20, 120, 40, 255])).save(&sweater).unwrap();
        let ctx = egui::Context::default();
        let mut references = References::new();
        assert!(!references.is_open());
        references.add(&ctx, vec![shirt.clone(), sweater.clone()]);
        references.add(&ctx, vec![shirt.clone()]);
        assert_eq!(references.pictures.len(), 2, "one that is there already is shown again");
        assert_eq!(references.at, 0);
        for _ in 0..500 {
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| references.show(ui.ctx()));
            if references.pictures.iter().all(|shown| shown.picture.is_some()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let size = |at: usize| references.pictures[at].picture.as_ref().unwrap().as_ref().unwrap().size();
        assert_eq!(size(0), [1600, 800], "made smaller");
        assert_eq!(size(1), [200, 300]);
        assert!(references.is_open());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
