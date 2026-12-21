//! Turns images into vectors away from the window, one at a time.

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    thread,
};

use crate::{
    Mode,
    image_file,
    pieces::keep_drawing,
    preview::Photo,
    settings::{LineUp, Saving},
    single::resample,
    vector::{Choices, Drawing, Drawn, Source, from_sheet, open_image},
    worker::{Made, Parts, load, save_files, unless_it_breaks},
    write::Art,
};

pub enum Command {
    Open(PathBuf),
    Draw { file: PathBuf, source: Arc<Source>, choices: Choices },
    Save { files: Vec<ToSave>, saving: Saving },
    /// Make files of the shapes, for another mode.
    Keep { files: Vec<ToSave>, mode: Mode },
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
    /// With why some of them couldn't be made.
    Kept(Vec<PathBuf>, Mode, Option<String>),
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
                Command::Keep { files, mode } => {
                    let (mut kept, mut problem) = (Vec::new(), None);
                    for todo in files {
                        let from = todo.file.clone();
                        match unless_it_breaks(|| keep_drawing(&todo.file.clone(), &*draw(todo)?)) {
                            Ok(file) => {
                                crate::ring::pass_on(&from, &file);
                                kept.push(file);
                            }
                            Err(why) => problem = Some(why),
                        }
                    }
                    tell(Event::Kept(kept, mode, problem));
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

/// The shapes of an image, if it has any.
fn draw(todo: ToSave) -> Result<Arc<Drawing>, String> {
    let ToSave { file, source, choices, drawing, bleed } = todo;
    let drawing = match drawing {
        Some(drawing) => drawing,
        None => {
            let source = source.map_or_else(|| open(&file).map(Arc::new), Ok)?;
            Arc::new(source.draw(&choices.unwrap_or_else(|| Choices::new(&source, bleed))))
        }
    };
    if drawing.mask.is_empty() { Err("Everything in this image is see-through".into()) } else { Ok(drawing) }
}

fn save(todo: ToSave, saving: &Saving, made: &mut Made) -> Result<Vec<PathBuf>, String> {
    let file = todo.file.clone();
    let drawing = draw(todo)?;
    let output = saving.vector;
    // The artwork as it was, where it is on the page with bleed.
    let original = if output.original {
        let own = if image_file::is_pdf(&file) { load(&file, false)? } else { image_file::open(&file)?.to_plain_sheet(true) };
        let times = (drawing.width as f64 - 2.0 * drawing.margin) / own.width as f64;
        Some(Cow::Owned(resample(&own, times, [-drawing.margin / times; 2], [drawing.width, drawing.height])))
    } else {
        None
    };
    let area = drawing.area();
    let size = (drawing.width, drawing.height);
    let mask = output.mask.then(|| (Cow::Borrowed(&drawing.mask[..]), size));
    let mut parts = Parts { original, art: None, mask, line_up: LineUp::NOTHING, keep: None };
    let drawing = match output.trim {
        true => {
            parts = parts.cropped(area, output);
            Arc::new(drawing.cropped(area))
        }
        false => drawing.clone(),
    };
    let sheet = (output.bleed && saving.as_image).then(|| drawing.to_sheet());
    let art = output.bleed.then(|| sheet.as_ref().map_or(Art::Vector(&drawing), Art::Picture));
    let mut new = Vec::new();
    save_files(&file, "", saving, output, made, Parts { art, ..parts }, &mut new)?;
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
        let apart = Output::BOTH;
        assert_eq!(try_save(apart, false), ["square bleed.pdf", "square mask.pdf"]);
        assert_eq!(try_save(Output { together: true, ..apart }, false), ["square bleed and mask.pdf"]);
        assert_eq!(try_save(apart, true), ["square bleed.pdf", "square mask.pdf"]);

        let sheet = read_sheet(&folder.join("square bleed.pdf"), false).unwrap();

        // The original goes with it, also when the empty space is cut off.
        for (trim, size) in [(false, (300, 200)), (true, (136, 136))] {
            let wanted = Output { original: true, path: true, trim, ..apart };
            assert_eq!(try_save(wanted, true), ["square bleed.pdf", "square mask.pdf", "square original.pdf"]);
            let [bleed, original] = ["bleed", "original"].map(|name| {
                read_sheet(&folder.join(format!("square {name}.pdf")), false).unwrap()
            });
            assert!(bleed.width.abs_diff(size.0) <= 2 && bleed.height.abs_diff(size.1) <= 2, "{}", bleed.width);
            // The image itself is filled to its edges, so that stays whole.
            assert_eq!((original.width, original.height), (300, 200));
            assert!(original.pixels[100 * 300 + 60][1] > 200 && original.pixels[5][4] == 255);
        }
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
