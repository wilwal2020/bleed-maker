//! Opens logos and makes them in every size, away from the window.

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
    bleed::Fix,
    settings::{LineUp, NewLogos, Saving},
    single::{Choices, Extra, Made, Placed, Size, Source, cut, make},
    thumb::Thumb,
    worker::{self, Parts, Suspect, save_files, unless_it_breaks},
    write::{Art, Group},
};

pub enum Command {
    Open { file: PathBuf, keep_rgb: bool },
    /// Make one size, which has this number.
    Make { file: PathBuf, number: u64, source: Arc<Source>, choices: Choices, extra: Arc<Extra> },
    /// Find the settings that make the bleed of this one better.
    AutoFix { file: PathBuf, number: u64, source: Arc<Source>, choices: Choices },
    /// The same for one part of the logo, on the largest size.
    AutoFixPart { file: PathBuf, part: usize, source: Arc<Source>, choices: Choices },
    /// Find the parts with bad bleed on this size, the largest.
    FindBad { file: PathBuf, source: Arc<Source>, choices: Choices },
    /// Find the colour that most of its edge has.
    Outline { file: PathBuf, number: u64, source: Arc<Source>, choices: Choices },
    Save { files: Vec<ToSave>, saving: Saving },
}

/// Those with more pixels aren't kept, to leave memory for something else.
const KEEP: usize = 20_000_000;

/// The last ones that were placed, the latest last. Their sliders may still be moving.
/// Two, as a smaller size is made with the largest one.
#[derive(Default)]
struct Last(Vec<(PathBuf, Arc<Source>, Placed)>);

impl Last {
    /// Where it is, once it is there.
    fn find(&mut self, file: &Path, source: &Arc<Source>, choices: &Choices) -> Result<usize, String> {
        let fits = |(of, from, placed): &(PathBuf, Arc<Source>, Placed)| of == file && Arc::ptr_eq(from, source) && placed.fits(choices);
        if let Some(at) = self.0.iter().position(fits) {
            let found = self.0.remove(at);
            self.0.push(found);
        } else {
            // The oldest goes first, to make room.
            if self.0.len() >= 2 {
                self.0.remove(0);
            }
            let placed = Placed::new(source, choices)?;
            self.0.push((file.to_owned(), source.clone(), placed));
        }
        Ok(self.0.len() - 1)
    }

    fn get(&mut self, file: &Path, source: Arc<Source>, choices: &Choices) -> Result<&Placed, String> {
        let at = self.find(file, &source, choices)?;
        Ok(&self.0[at].2)
    }

    /// Made like the largest size, if it isn't that.
    fn make(&mut self, file: &Path, source: Arc<Source>, choices: &Choices, extra: &Extra) -> Result<Made, String> {
        let Some(largest) = choices.of_largest() else { return Ok(self.get(file, source, choices)?.make(choices, extra)) };
        self.find(file, &source, choices)?;
        self.find(file, &source, &largest)?;
        let [own, large] = [0, 1].map(|at| &self.0[at].2);
        Ok(own.make_like(large, choices, extra))
    }

    fn make_room(&mut self) {
        // The largest may stay a little longer, as the smaller ones need it.
        self.0.retain(|(.., placed)| placed.pixels() <= KEEP * 2);
        let total: usize = self.0.iter().map(|(.., placed)| placed.pixels()).sum();
        if total > KEEP * 2 {
            self.0.clear();
        }
    }
}

/// A logo to save, with whatever is already worked out for it.
pub struct ToSave {
    pub file: PathBuf,
    pub source: Option<Arc<Source>>,
    /// None if it was never opened.
    pub sizes: Vec<(Size, Fix, Option<Made>)>,
    /// For when there are no sizes yet.
    pub new: NewLogos,
    pub extra: Arc<Extra>,
}

pub enum Event {
    Opened(PathBuf, Arc<Source>),
    Unreadable(PathBuf, String),
    Made(PathBuf, u64, Result<Made, String>),
    /// Nothing if there are no streaks.
    AutoFix(PathBuf, u64, Option<Fix>),
    AutoFixPart(PathBuf, usize, Option<Fix>),
    Outline(PathBuf, u64, [u8; 3]),
    /// The parts with bad bleed on a size, a small picture of the size, and where the
    /// logo is on it.
    Bad(PathBuf, Size, Vec<Suspect>, Thumb, [usize; 4]),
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
        let (mut made, mut last) = (worker::Made::new(), Last::default());
        for command in todo {
            match command {
                Command::Open { file, keep_rgb } => match unless_it_breaks(|| Source::open(&file, keep_rgb)) {
                    Ok(source) => tell(Event::Opened(file, Arc::new(source))),
                    Err(why) => tell(Event::Unreadable(file, why)),
                },
                Command::Make { file, number, source, choices, extra } => {
                    let result = unless_it_breaks(|| last.make(&file, source, &choices, &extra));
                    last.make_room();
                    tell(Event::Made(file, number, result));
                }
                Command::AutoFix { file, number, source, choices } => {
                    // Found on the largest size, as what is done at the edge counts in its pixels.
                    let on = choices.of_largest().unwrap_or(choices);
                    let found = unless_it_breaks(|| Ok(last.get(&file, source, &on)?.auto_fix()));
                    last.make_room();
                    tell(Event::AutoFix(file, number, found.unwrap_or(None)));
                }
                Command::AutoFixPart { file, part, source, choices } => {
                    let on = choices.of_largest().unwrap_or(choices);
                    let found = unless_it_breaks(|| Ok(last.get(&file, source, &on)?.auto_fix_part(part)));
                    last.make_room();
                    tell(Event::AutoFixPart(file, part, found.unwrap_or(None)));
                }
                Command::FindBad { file, source, choices } => {
                    let found = unless_it_breaks(|| {
                        let placed = last.get(&file, source, &choices)?;
                        Ok((placed.suspects(), placed.logo()))
                    });
                    last.make_room();
                    if let Ok(((suspects, thumb), logo)) = found {
                        tell(Event::Bad(file, choices.size, suspects, thumb, logo));
                    }
                }
                Command::Outline { file, number, source, choices } => {
                    let found = unless_it_breaks(|| Ok(last.get(&file, source, &choices)?.outline()));
                    last.make_room();
                    tell(Event::Outline(file, number, found.unwrap_or_default()));
                }
                Command::Save { files, saving } => {
                    last = Last::default();
                    for todo in files {
                        let file = todo.file.clone();
                        tell(Event::Saving(file.clone()));
                        match unless_it_breaks(|| save(todo, &saving, &mut made)) {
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

fn save(todo: ToSave, saving: &Saving, made: &mut worker::Made) -> Result<Vec<PathBuf>, String> {
    let ToSave { file, source, mut sizes, new: start, extra } = todo;
    let output = saving.single;
    let open = |file: &Path| Source::open(file, saving.keep_rgb).map(Arc::new);
    let source = source.map_or_else(|| open(&file), Ok)?;
    if sizes.is_empty() {
        sizes = source.first_sizes(&start, output.trim).into_iter().map(|size| (size, Fix::nothing(0), None)).collect();
    }
    let largest = largest_of(&source, sizes.iter().map(|(size, ..)| *size));
    // Every size is grouped as the smallest one is, so that one is made first.
    let wide = |size: &Size| f64::from(source.both_sides(*size)[0]);
    let mut order: Vec<(usize, (Size, Fix, Option<Made>))> = sizes.into_iter().enumerate().collect();
    order.sort_by(|(_, a), (_, b)| wide(&a.0).total_cmp(&wide(&b.0)));
    let mut smallest: Option<(Vec<worker::Piece>, [usize; 4])> = None;
    // The files of each size, in the order the sizes were given.
    let mut each: Vec<(usize, Vec<PathBuf>)> = Vec::new();
    for (number, (size, fix, ready)) in order {
        let mut new = Vec::new();
        let choices = Choices { size, fix, trim: output.trim, like: largest, extra: extra.key() };
        let result = ready.filter(|ready| ready.choices == choices).map_or_else(|| make(&source, &choices, &extra), Ok)?;
        let original = match output.original {
            true => {
                let (sheet, logo) = source.place(&choices)?;
                // By itself it needs no room for bleed. Its middle is still that of
                // the others.
                Some(if output.trim && !output.original_inside() { cut(&sheet, logo) } else { sheet })
            }
            false => None,
        };
        let sheet = result.after.sheet();
        let label = format!(" {}", size.name());
        // Each logo in a group or a file of its own.
        let pieces: Vec<worker::Piece> = match saving.apart_single {
            true => match &smallest {
                Some((like, like_logo)) => worker::groups_like(worker::pieces_of(sheet), result.logo, like, *like_logo),
                None => worker::join_pieces(worker::pieces_of(sheet), &extra.joins_on(result.logo)),
            },
            false => Vec::new(),
        };
        if smallest.is_none() {
            smallest = Some((pieces.clone(), result.logo));
        }
        if pieces.len() > 1 && saving.apart_single_files {
            let original = original.as_ref().filter(|original| (original.width, original.height) == (sheet.width, sheet.height));
            let mask = output.mask.then_some(&result.mask[..]);
            worker::save_each(&file, &label, saving, output, made, sheet, &pieces, original, mask, None, &mut new)?;
            each.push((number, new));
            continue;
        }
        let group = (pieces.len() > 1).then(|| Group { sheet, pieces: worker::grouped(sheet, &pieces, [0, 0]) });
        let art = group.as_ref().map_or(Art::Picture(sheet), Art::Grouped);
        let parts = Parts {
            original: original.map(Cow::Owned),
            art: output.bleed.then_some(art),
            mask: output.mask.then_some((Cow::Borrowed(&result.mask[..]), (sheet.width, sheet.height))),
            line_up: LineUp::NOTHING,
            keep: None,
        };
        save_files(&file, &label, saving, output, made, parts, &mut new)?;
        each.push((number, new));
    }
    each.sort_by_key(|(number, _)| *number);
    Ok(each.into_iter().flat_map(|(_, new)| new).collect())
}

/// The largest of these sizes, if there is more than one.
pub fn largest_of(source: &Source, sizes: impl Iterator<Item = Size>) -> Option<Size> {
    let all: Vec<Size> = sizes.collect();
    let area = |size: &Size| {
        let [wide, high] = source.both_sides(*size);
        wide * high
    };
    (all.len() > 1).then(|| all.iter().copied().max_by(|a, b| area(a).total_cmp(&area(b)))).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read::read_sheet, settings::Output};

    #[test]
    fn every_size_gets_its_own_files() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-single-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let picture = image::RgbaImage::from_fn(600, 500, |x, y| {
            let inside = (100..500).contains(&x) && (100..300).contains(&y);
            image::Rgba(if inside { [200, 0, 0, 255] } else { [0; 4] })
        });
        let file = folder.join("Cat original.png");
        picture.save(&file).unwrap();
        let mut saving = Saving { folder: Some(folder.join("out")), ..Saving::default() };
        let mut made = worker::Made::new();
        let sizes = [(true, 2.0, 1.0), (false, 3.0, 4.0)].map(|(tall, cm, bleed)| (Size { tall, cm, bleed }, Fix::nothing(0), None));
        let mut try_save = |output: Output, saving: &mut Saving| {
            saving.single = output;
            let todo = ToSave {
                file: file.clone(),
                source: None,
                sizes: sizes.to_vec(),
                new: NewLogos::default(),
                extra: Arc::new(Extra::default()),
            };
            let files = save(todo, saving, &mut made).unwrap();
            files.iter().map(|to| crate::parts::file_name(to)).collect::<Vec<_>>()
        };
        let all = Output { original: true, trim: true, ..Output::BOTH };
        let names = try_save(all, &mut saving);
        let expected = ["2 cm tall bleed", "2 cm tall mask", "2 cm tall original", "3 cm wide bleed", "3 cm wide mask", "3 cm wide original"];
        assert_eq!(names, expected.map(|name| format!("Cat {name}.pdf")));

        // The original is cut off right at the logo, the bleed right at its edge.
        let read = |name: &str| read_sheet(&folder.join("out").join(name), false).unwrap();
        let (bleed, original) = (read("Cat 2 cm tall bleed.pdf"), read("Cat 2 cm tall original.pdf"));
        let high = (2.0 / 2.54 * 300.0_f64).round() as usize;
        assert!(original.height.abs_diff(high) <= 1 && original.width.abs_diff(2 * high) <= 1);
        assert_eq!((bleed.width - original.width, bleed.height - original.height), (24, 24));
        assert!(original.pixels.iter().all(|pixel| pixel[4] > 60));

        // In one file the original is at the bottom and the mask on top.
        let names = try_save(Output { together: true, ..all }, &mut saving);
        assert_eq!(names, ["Cat 2 cm tall bleed and mask.pdf", "Cat 3 cm wide bleed and mask.pdf"]);
        let bytes = std::fs::read(folder.join("out").join(&names[0])).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        let at = |name: &str| text.find(&format!("/Name ({name})")).unwrap();
        assert!(at("Original") < at("Artwork") && at("Artwork") < at("Mask"));
        // Or it stays out of that, and is the same file as before.
        let apart = Output { together: true, original_apart: true, ..all };
        let names = try_save(apart, &mut saving);
        let expected = ["2 cm tall bleed and mask", "2 cm tall original", "3 cm wide bleed and mask", "3 cm wide original"];
        assert_eq!(names, expected.map(|name| format!("Cat {name}.pdf")));
        let bytes = std::fs::read(folder.join("out").join(&names[0])).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("/Name (Original)") && text.contains("/Name (Artwork)") && text.contains("/Name (Mask)"));
        assert!(read(&names[1]).pixels == original.pixels);
        // With only two of them nothing is left to put together.
        let names = try_save(Output { mask: false, ..apart }, &mut saving);
        let expected = ["2 cm tall bleed", "2 cm tall original", "3 cm wide bleed", "3 cm wide original"];
        assert_eq!(names, expected.map(|name| format!("Cat {name}.pdf")));
        // Without the mask it looks like the artwork with bleed.
        let names = try_save(Output { together: true, mask: false, ..all }, &mut saving);
        assert!(read(&names[0]).pixels == bleed.pixels);

        // Saving again replaces them.
        assert_eq!(try_save(Output { together: true, ..all }, &mut saving), names);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
