//! Turns images into vectors away from the window, one at a time.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    thread,
};

use crate::{
    image_file,
    preview::Photo,
    settings::Saving,
    vector::{Choices, Drawing, Drawn, Source, from_sheet, open_image},
    worker::{Made, Parts, load, save_files},
    write::Art,
};

pub enum Command {
    Open(PathBuf),
    Draw { file: PathBuf, source: Arc<Source>, choices: Choices },
    Save { files: Vec<ToSave>, saving: Saving },
}

/// An image to save, with whatever is already worked out for it.
pub struct ToSave {
    pub file: PathBuf,
    pub source: Option<Arc<Source>>,
    /// Nothing if the image was never opened.
    pub choices: Option<Choices>,
    pub drawing: Option<Arc<Drawing>>,
    pub bleed: f32,
}

pub enum Event {
    Opened(PathBuf, Arc<Source>, Arc<Photo>),
    Unreadable(PathBuf, String),
    /// The result without and with bleed.
    Drawn(PathBuf, Choices, Arc<Drawn>, Arc<Drawn>),
    Saving(PathBuf),
    Saved(PathBuf, Vec<PathBuf>),
    NotSaved(PathBuf, String),
    SavingDone,
}

pub fn start(wake: impl Fn() + Send + 'static) -> (Sender<Command>, Receiver<Event>) {
    let (commands, todo) = channel();
    let (news, events) = channel();
    thread::spawn(move || {
        let tell = |event| {
            let _ = news.send(event);
            wake();
        };
        let mut made = Made::new();
        for command in todo {
            match command {
                Command::Open(file) => match open(&file) {
                    Ok(source) => {
                        let photo = Photo::new(source.image.width, &source.image.pixels);
                        tell(Event::Opened(file, Arc::new(source), Arc::new(photo)));
                    }
                    Err(why) => tell(Event::Unreadable(file, why)),
                },
                Command::Draw { file, source, choices } => {
                    let drawing = Arc::new(source.draw(&choices));
                    let plain = Drawn::new(drawing.clone(), false);
                    let with_bleed = Drawn::new(drawing, true);
                    tell(Event::Drawn(file, choices, Arc::new(plain), Arc::new(with_bleed)));
                }
                Command::Save { files, saving } => {
                    for todo in files {
                        let file = todo.file.clone();
                        tell(Event::Saving(file.clone()));
                        match save(todo, &saving, &mut made) {
                            Ok(made) => tell(Event::Saved(file, made)),
                            Err(why) => tell(Event::NotSaved(file, why)),
                        }
                    }
                    tell(Event::SavingDone);
                }
            }
        }
    });
    (commands, events)
}

fn open(file: &Path) -> Result<Source, String> {
    if image_file::is_pdf(file) {
        Ok(from_sheet(&load(file, false)?))
    } else {
        open_image(file)
    }
}

fn save(todo: ToSave, saving: &Saving, made: &mut Made) -> Result<Vec<PathBuf>, String> {
    let ToSave { file, source, choices, drawing, bleed } = todo;
    let drawing = match drawing {
        Some(drawing) => drawing,
        None => {
            let source = source.map_or_else(|| open(&file).map(Arc::new), Ok)?;
            Arc::new(source.draw(&choices.unwrap_or_else(|| Choices::new(&source, bleed))))
        }
    };
    if drawing.mask.is_empty() {
        return Err("Everything in this image is see-through".into());
    }
    let output = saving.vector;
    let sheet = (output.bleed && saving.as_image).then(|| drawing.to_sheet());
    let art = output.bleed.then(|| sheet.as_ref().map_or(Art::Vector(&drawing), Art::Picture));
    let mask = output.mask.then_some((&drawing.mask[..], (drawing.width, drawing.height)));
    let mut new = Vec::new();
    save_files(&file, "", saving, output, made, Parts { original: None, art, mask }, &mut new)?;
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read::read_sheet, settings::Output};

    #[test]
    fn an_image_is_saved_as_vector_image_or_one_file() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-vector-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        // A red square with a white one inside, on white.
        let picture = image::RgbImage::from_fn(300, 200, |x, y| {
            let within = |from, to| (from..to).contains(&x) && (from..to).contains(&y);
            image::Rgb(if within(40, 160) && !within(80, 120) { [200, 0, 0] } else { [255; 3] })
        });
        let file = folder.join("square.png");
        picture.save(&file).unwrap();
        let mut made = Made::new();
        let mut try_save = |output, as_image| {
            let saving = Saving { vector: output, as_image, ..Saving::default() };
            let todo = ToSave { file: file.clone(), source: None, choices: None, drawing: None, bleed: 0.6 };
            let new = save(todo, &saving, &mut made).unwrap();
            new.iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        let apart = Output { bleed: true, mask: true, original: false, together: false, original_apart: false };
        assert_eq!(try_save(apart, false), ["square bleed.pdf", "square mask.pdf"]);
        assert_eq!(try_save(Output { together: true, ..apart }, false), ["square bleed and mask.pdf"]);
        assert_eq!(try_save(apart, true), ["square bleed.pdf", "square mask.pdf"]);

        let sheet = read_sheet(&folder.join("square bleed.pdf"), false).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!((sheet.width, sheet.height), (300, 200));
        let at = |x: usize, y: usize| sheet.pixels[y * 300 + x];
        // Outside is gone, bleed goes 7 pixels out, the inside stays white.
        assert_eq!((at(20, 100)[4], at(30, 100)[4]), (0, 0));
        assert_eq!(at(36, 100), at(60, 100));
        assert!(at(60, 100)[1] > 200 && at(60, 100)[4] == 255);
        assert_eq!(at(100, 100), [0, 0, 0, 0, 255]);
    }
}
