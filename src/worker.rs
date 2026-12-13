//! Does the slow work away from the window, one file at a time.

use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    thread,
};

use crate::{
    bleed::{Fix, Patch, add_bleed, change_bleed, lift_marks, paint_marks},
    image_file,
    logos::Logos,
    preview::{Look, Preview},
    read::read_sheet,
    settings::{Output, Saving},
    sheet::{DPI, Sheet},
    trace::{Shape, trace},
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

pub enum Command {
    /// Get a file ready to look at, with this much bleed in millimetres. The
    /// original and its mask are passed along if it has been opened before.
    Prepare { file: PathBuf, bleed: f32, fixes: Vec<Fix>, before: Option<Original>, mask: Option<Mask> },
    /// Make the edge and bleed of one logo again.
    Change { file: PathBuf, bleed: f32, before: Original, fix: Fix },
    Save { files: Vec<ToSave>, bleed: f32, saving: Saving },
}

/// A file to save, with whatever is already worked out for it.
pub struct ToSave {
    pub file: PathBuf,
    pub fixes: Vec<Fix>,
    pub before: Option<Original>,
    pub after: Option<Arc<Preview>>,
    pub mask: Option<Mask>,
}

pub enum Event {
    Before(PathBuf, Original),
    After(PathBuf, f32, Vec<Fix>, Arc<Preview>),
    Changed { file: PathBuf, bleed: f32, fix: Fix, patch: Patch },
    Mask(PathBuf, Mask),
    Unreadable(PathBuf, String),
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
                Command::Prepare { file, bleed, fixes, before, mask } => {
                    let before = match before.map_or_else(|| open(&file), Ok) {
                        Ok(before) => before,
                        Err(why) => {
                            tell(Event::Unreadable(file, why));
                            continue;
                        }
                    };
                    tell(Event::Before(file.clone(), before.clone()));
                    if mask.is_none() {
                        tell(Event::Mask(file.clone(), Arc::new(trace(before.preview.sheet()))));
                    }
                    let after = Preview::new(with_bleed(&before, bleed, &fixes));
                    tell(Event::After(file, bleed, fixes, Arc::new(after)));
                }
                Command::Change { file, bleed, before, fix } => {
                    let patch = change_bleed(before.preview.sheet(), pixels(bleed), &before.logos, fix);
                    tell(Event::Changed { file, bleed, fix, patch });
                }
                Command::Save { files, bleed, saving } => {
                    for todo in files {
                        let file = todo.file.clone();
                        tell(Event::Saving(file.clone()));
                        match save(todo, bleed, &saving, &mut made) {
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

fn open(file: &Path) -> Result<Original, String> {
    let mut sheet = load(file)?;
    let logos = Arc::new(Logos::find(&sheet));
    paint_marks(&mut sheet);
    Ok(Original { preview: Arc::new(Preview::new(sheet)), logos })
}

fn with_bleed(before: &Original, bleed: f32, fixes: &[Fix]) -> Sheet {
    let mut sheet = before.preview.sheet().clone();
    lift_marks(&mut sheet);
    add_bleed(&mut sheet, pixels(bleed), &before.logos, fixes);
    sheet
}

fn pixels(mm: f32) -> f32 {
    mm / 25.4 * DPI as f32
}

pub fn load(file: &Path) -> Result<Sheet, String> {
    if is_ours(file) {
        return Err("This file was made by this app. Use the original artwork instead".into());
    }
    if image_file::is_image(file) { Ok(image_file::open(file)?.to_sheet()) } else { read_sheet(file) }
}

/// The files made since the app was opened, and which artwork each belongs to.
pub type Made = HashMap<PathBuf, PathBuf>;

/// Makes the wanted files, using what is already worked out.
fn save(todo: ToSave, bleed: f32, saving: &Saving, made: &mut Made) -> Result<Vec<PathBuf>, String> {
    let ToSave { file, fixes, before, after, mask } = todo;
    let output = saving.bleed;
    let before = match before {
        Some(before) => Some(before),
        None if output.mask && mask.is_none() || output.bleed && after.is_none() => Some(open(&file)?),
        None => None,
    };
    let opened = || before.as_ref().expect("opened when something is missing");
    let after = output.bleed.then(|| after.unwrap_or_else(|| Arc::new(Preview::new(with_bleed(opened(), bleed, &fixes)))));
    let opened_one = before.as_ref().map(|before| &before.preview);
    let size = after.as_ref().or(opened_one).map_or((0, 0), |sheet| sheet.size());
    let mask = output.mask.then(|| mask.unwrap_or_else(|| Arc::new(trace(opened().preview.sheet()))));
    let art = after.as_ref().map(|after| Art::Picture(after.sheet()));
    save_files(&file, saving, output, made, art, mask.as_ref().map(|mask| (&mask[..], size)))
}

/// Saves the artwork and the mask, on their own or together.
pub fn save_files(
    file: &Path,
    saving: &Saving,
    output: Output,
    made: &mut Made,
    art: Option<Art>,
    mask: Option<(&[Shape], (usize, usize))>,
) -> Result<Vec<PathBuf>, String> {
    make_folder(&saving.folder_for(file))?;
    let mut new = Vec::new();
    let mut place = |ending: &str| {
        let to = free_place(file, saving, ending, made, &new);
        new.push(to.clone());
        to
    };
    match (art, mask) {
        (Some(art), Some((mask, _))) if output.one_file() => {
            write::save_together(art, mask, &place(&saving.together_ending)).map_err(not_saved)?;
        }
        (art, mask) => {
            if let Some(art) = art {
                write::save_art(art, &place(&saving.bleed_ending)).map_err(not_saved)?;
            }
            if let Some((mask, (width, height))) = mask {
                write::save_mask(mask, width, height, &place(&saving.mask_ending)).map_err(not_saved)?;
            }
        }
    }
    made.extend(new.iter().map(|to| (to.clone(), file.to_owned())));
    Ok(new)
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
fn is_ours(file: &Path) -> bool {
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
            ToSave { file, fixes: Vec::new(), before: None, after: None, mask: None }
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
        assert!(load(&folder.join("cat bleed.pdf")).is_err());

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
        let only_bleed = Output { bleed: true, mask: false, together: true };
        saving = Saving { folder: Some(folder.join("out/new")), grouped: true, bleed: only_bleed, ..Saving::default() };
        let first = save(artwork("a/cow.pdf"), 0.6, &saving, &mut made).unwrap();
        let second = save(artwork("b/cow.pdf"), 0.6, &saving, &mut made).unwrap();
        assert_eq!(first, in_folder(&["out/new/cow/cow bleed.pdf"]));
        assert_eq!(second, in_folder(&["out/new/cow/cow bleed 2.pdf"]));
        std::fs::remove_dir_all(&folder).unwrap();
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
            let mut sheet = load(Path::new(file)).unwrap();
            let read = start.elapsed();
            // Set BLEED_AT to a place on the sheet, how far to clean that logo, and
            // how much to even out its bleed, or -1.
            let set: Vec<f32> = std::env::var("BLEED_AT")
                .map_or(Vec::new(), |v| v.split(',').map(|v| v.parse().unwrap()).collect());
            let logos = Logos::find(&sheet);
            println!("{} logos", logos.count());
            (0..logos.count()).for_each(|i| println!("  {i} {:?}", logos.area(i)));
            let start = std::time::Instant::now();
            let fix = |s: &[f32]| Fix {
                logo: logos.near(s[0], s[1]).unwrap(),
                clean: s[2] as usize,
                even: Some(s[3]).filter(|v| *v >= 0.0),
            };
            let fixes: Vec<Fix> = set.chunks(4).map(fix).collect();
            if mm > 0.0 { add_bleed(&mut sheet, pixels(mm), &logos, &fixes) } else { paint_marks(&mut sheet) }
            println!("bleed: {:.2?}", start.elapsed());
            if let Some(fix) = fixes.first() {
                let start = std::time::Instant::now();
                let before = open(Path::new(file)).unwrap();
                println!("open again: {:.2?}", start.elapsed());
                let start = std::time::Instant::now();
                let patch = change_bleed(before.preview.sheet(), pixels(mm), &logos, *fix);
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
                let opened = open(Path::new(file)).unwrap();
                let start = std::time::Instant::now();
                let shapes = trace(opened.preview.sheet());
                let count: usize = shapes.iter().map(|s| s.segments.len()).sum();
                println!("mask: {:.2?}, {} shapes, {count} segments", start.elapsed(), shapes.len());
                let name = Path::new(file).file_stem().unwrap().to_string_lossy().into_owned();
                let to = Path::new(&to).join(format!("{name}.pdf"));
                write::save_mask(&shapes, sheet.width, sheet.height, &to).unwrap();
            }
            if let Ok(to) = std::env::var("BLEED_OUT") {
                let name = Path::new(file).file_stem().unwrap().to_string_lossy().into_owned();
                write::save_pdf(&sheet, &Path::new(&to).join(format!("{name}.pdf"))).unwrap();
            }
        }
    }
}
