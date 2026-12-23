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
    settings::{LineUp, MOST_SIZES, NewLogos, Saving},
    single::{Choices, Extra, Made, Placed, Size, Source, cut},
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
#[derive(Default)]
struct Last(Vec<(PathBuf, Arc<Source>, Placed)>);

/// Every size of a logo, and the one that they are made like.
const MOST_PLACED: usize = MOST_SIZES + 1;

impl Last {
    /// Where it is, once it is there.
    fn find(&mut self, file: &Path, source: &Arc<Source>, choices: &Choices) -> Result<usize, String> {
        let fits = |(of, from, placed): &(PathBuf, Arc<Source>, Placed)| of == file && Arc::ptr_eq(from, source) && placed.fits(choices);
        if let Some(at) = self.0.iter().position(fits) {
            let found = self.0.remove(at);
            self.0.push(found);
        } else {
            // The oldest go first, to make room. The last one stays, as a smaller size is
            // made with the largest one.
            while self.0.len() > 1 && (self.0.len() >= MOST_PLACED || self.pixels() > KEEP) {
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
        let [.., (.., own), (.., large)] = &self.0[..] else { return Err("The largest size is gone".into()) };
        Ok(own.make_like(large, choices, extra))
    }

    fn pixels(&self) -> usize {
        self.0.iter().map(|(.., placed)| placed.pixels()).sum()
    }

    /// Forgets those of other files.
    fn only(&mut self, file: &Path) {
        self.0.retain(|(of, ..)| of == file);
    }

    fn make_room(&mut self) {
        // The largest may stay a little longer, as the smaller ones need it.
        self.0.retain(|(.., placed)| placed.pixels() <= KEEP * 2);
        while self.pixels() > KEEP * 2 {
            self.0.remove(0);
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
                    for todo in files {
                        let file = todo.file.clone();
                        tell(Event::Saving(file.clone()));
                        last.only(&file);
                        let saved = unless_it_breaks(|| save(todo, &saving, &mut made, &mut last));
                        last.make_room();
                        match saved {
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

fn save(todo: ToSave, saving: &Saving, made: &mut worker::Made, last: &mut Last) -> Result<Vec<PathBuf>, String> {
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
    // Vector artwork that stays vector at every size, with the bleed below it.
    let kept = match saving.keep_vector_single && output.bleed {
        true => crate::keep::artwork(&file).map(|art| {
            // The path of the shapes doesn't go around an outline.
            let mask = (output.mask && crate::ring::of(&file).is_none()).then(|| crate::keep::mask(&file)).flatten().map(Arc::new);
            (Arc::new(art), mask)
        }),
        false => None,
    };
    // The files of each size, in the order the sizes were given.
    let mut each: Vec<(usize, Vec<PathBuf>)> = Vec::new();
    // Those of all sizes, as logos of two sizes can round to the same name.
    let mut new: Vec<PathBuf> = Vec::new();
    for (number, (size, fix, ready)) in order {
        let earlier = new.len();
        let choices = Choices { size, fix, trim: output.trim, like: largest, extra: extra.key(), ring: crate::ring::of(&file) };
        let result = ready.filter(|ready| ready.choices == choices).map_or_else(|| last.make(&file, source.clone(), &choices, &extra), Ok)?;
        let original = match output.original {
            true => {
                let placed = last.get(&file, source.clone(), &choices)?;
                // By itself it needs no room for bleed. Its middle is still that of
                // the others.
                Some(if output.trim && !output.original_inside() { cut(placed.sheet(), placed.logo()) } else { placed.sheet().clone() })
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
        let keep = kept.as_ref().map(|(art, mask)| worker::Keep {
            art: Some(art.clone()),
            mask: mask.clone(),
            pieces: match pieces.is_empty() {
                true => worker::pieces_of(sheet),
                false => pieces.iter().flat_map(|piece| piece.parts.clone()).collect(),
            },
            area: [0, 0, sheet.width, sheet.height],
            place: result.page,
        });
        if pieces.len() > 1 && saving.apart_single_files {
            let original = original.as_ref().filter(|original| (original.width, original.height) == (sheet.width, sheet.height));
            let mask = output.mask.then_some(&result.mask[..]);
            // Each is called by its own size, not by that of all of them together.
            let label = |piece: &worker::Piece| {
                let [left, top, right, bottom] = piece.without_bleed(&result.mask);
                format!(" {}", size.of_pixels(if size.tall { bottom - top } else { right - left }).name())
            };
            worker::save_each(&file, &label, saving, output, made, sheet, &pieces, original, mask, keep.as_ref(), &mut new)?;
            each.push((number, new[earlier..].to_vec()));
            continue;
        }
        let group = (pieces.len() > 1).then(|| Group { sheet, pieces: worker::grouped(sheet, &pieces, [0, 0]) });
        let art = group.as_ref().map_or(Art::Picture(sheet), Art::Grouped);
        let parts = Parts {
            original: original.map(Cow::Owned),
            art: output.bleed.then_some(art),
            mask: output.mask.then_some((Cow::Borrowed(&result.mask[..]), (sheet.width, sheet.height))),
            line_up: LineUp::NOTHING,
            keep,
        };
        save_files(&file, &label, saving, output, made, parts, &mut new)?;
        each.push((number, new[earlier..].to_vec()));
    }
    each.sort_by_key(|(number, _)| *number);
    Ok(each.into_iter().flat_map(|(_, new)| new).collect())
}

/// The size every size is made like: the largest of them, or the size of the logo in its
/// file when that is larger. Nothing when that is the only size itself.
pub fn largest_of(source: &Source, sizes: impl Iterator<Item = Size>) -> Option<Size> {
    let all: Vec<Size> = sizes.collect();
    let area = |size: &Size| {
        let [wide, high] = source.both_sides(*size);
        wide * high
    };
    let largest = all.iter().copied().max_by(|a, b| area(a).total_cmp(&area(b)))?;
    let base = source.base_size(largest);
    (all.len() > 1 || base != largest).then_some(base)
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
            let files = save(todo, saving, &mut made, &mut Last::default()).unwrap();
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

    #[test]
    fn every_size_falls_apart_into_the_same_files() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-single-apart-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        // Blocks with gaps of 2, 6, 14 and 40 pixels, and a ring with a dot in it.
        let picture = image::RgbaImage::from_fn(1400, 300, |x, y| {
            let blocks = [(40, 200), (202, 300), (306, 420), (434, 600), (640, 800)];
            let block = blocks.iter().any(|&(l, r)| (l..r).contains(&x)) && (60..240).contains(&y);
            let (dx, dy) = (x as f32 - 1100.0, y as f32 - 150.0);
            let round = (dx * dx + dy * dy).sqrt();
            let ring = (90.0..120.0).contains(&round) || round < 20.0;
            image::Rgba(if block || ring { [20, 20, 200, 255] } else { [0; 4] })
        });
        let file = folder.join("Rad.png");
        picture.save(&file).unwrap();
        let mut made = worker::Made::new();
        let mut all = Vec::new();
        let small = Size { tall: false, cm: 3.0, bleed: 1.0 };
        let sizes = [small, Size { cm: 10.0, ..small }, Size { cm: 30.0, ..small }, Size { tall: true, cm: 8.0, bleed: 0.0 }];
        for (at, size) in sizes.into_iter().enumerate() {
            let saving = Saving {
                folder: Some(folder.join(format!("out {at}"))),
                single: Output { bleed: true, mask: false, original: false, trim: true, ..Output::BOTH },
                apart_single: true,
                apart_single_files: true,
                ..Saving::default()
            };
            let sizes = vec![(small, Fix::nothing(0), None), (size, Fix::nothing(0), None)];
            let todo = ToSave { file: file.clone(), source: None, sizes, new: NewLogos::default(), extra: Arc::new(Extra::default()) };
            let files = save(todo, &saving, &mut made, &mut Last::default()).unwrap();
            // The name says how large what is in the file really is, without its bleed.
            for (at, to) in files.iter().enumerate() {
                let (sheet, size) = (read_sheet(to, false).unwrap(), if at < 2 { small } else { size });
                let pixels = if size.tall { sheet.height } else { sheet.width };
                let cm = pixels as f32 / 300.0 * 2.54 - size.bleed * 0.2;
                let name = crate::parts::file_name(to);
                let said: f32 = name.split(' ').nth(1).unwrap().parse().unwrap();
                assert!((said - cm).abs() < 0.08, "{name} is {cm} cm");
            }
            all.push(files.iter().map(|to| crate::parts::file_name(to)).collect::<Vec<_>>());
        }
        std::fs::remove_dir_all(&folder).unwrap();
        // The blocks are 760 of the 1180 pixels across, and the ring 240. Each is called by
        // its own width without the bleed, and nothing is saved over another.
        let small = ["Rad 1.9 cm wide logo 1 bleed.pdf", "Rad 0.6 cm wide logo 2 bleed.pdf"];
        assert_eq!(all[0], [small[0], small[1], "Rad 1.9 cm wide logo 1 bleed 2.pdf", "Rad 0.6 cm wide logo 2 bleed 2.pdf"]);
        assert_eq!(all[1], [small[0], small[1], "Rad 6.4 cm wide logo 1 bleed.pdf", "Rad 2 cm wide logo 2 bleed.pdf"]);
        assert_eq!(all[2], [small[0], small[1], "Rad 19.3 cm wide logo 1 bleed.pdf", "Rad 6.1 cm wide logo 2 bleed.pdf"]);
        // Also when it is the height that is given, and without any bleed.
        assert_eq!(all[3], [small[0], small[1], "Rad 6 cm tall logo 1 bleed.pdf", "Rad 8 cm tall logo 2 bleed.pdf"]);
    }

    #[test]
    fn one_small_size_is_made_like_the_size_in_the_file() {
        let mut picture = crate::sheet::Sheet::new(900, 700);
        for y in 100..300 {
            for x in 60..460 {
                picture.pixels[y * 900 + x] = [0, 250, 250, 0, 255];
            }
        }
        let source = Source::for_tests(picture);
        // 400 pixels across at 300 per inch is 3.4 cm.
        let own = 400.0 / 300.0 * 2.54;
        let size = |cm: f32| Size { tall: false, cm, bleed: 1.0 };
        let base = largest_of(&source, [size(1.0)].into_iter()).unwrap();
        assert!((base.cm - own).abs() < 0.05 && !base.tall && base.bleed == 1.0, "{base:?}");
        // Larger than that, the largest is what the others are made like, and alone it is itself.
        assert_eq!(largest_of(&source, [size(1.0), size(5.0)].into_iter()), Some(size(5.0)));
        assert_eq!(largest_of(&source, [size(5.0)].into_iter()), None);
        assert_eq!(largest_of(&source, std::iter::empty()), None);
    }

    #[test]
    fn vector_artwork_stays_vector_at_every_size() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-single-keep-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("shapes.pdf");
        crate::keep::tests::shapes_pdf(&file, false);
        let mut made = worker::Made::new();
        let mut save_as = |keep: bool, trim: bool, cm: f32| {
            let saving = Saving {
                folder: Some(folder.join(format!("out {keep} {trim} {cm}"))),
                single: Output { bleed: true, mask: false, original: false, trim, ..Output::BOTH },
                keep_vector_single: keep,
                ..Saving::default()
            };
            let todo = ToSave {
                file: file.clone(),
                source: None,
                sizes: vec![(Size { tall: false, cm, bleed: 1.0 }, Fix::nothing(0), None)],
                new: NewLogos::default(),
                extra: Arc::new(Extra::default()),
            };
            save(todo, &saving, &mut made, &mut Last::default()).unwrap().remove(0)
        };
        for (trim, cm) in [(true, 4.0), (false, 9.0), (true, 1.5)] {
            let (vector, picture) = (save_as(true, trim, cm), save_as(false, trim, cm));
            let text = String::from_utf8_lossy(&std::fs::read(&vector).unwrap()).into_owned();
            assert!(text.contains("/Form"), "kept as a form");
            // The shapes lie right on top of the picture of them.
            let (a, b) = (read_sheet(&vector, false).unwrap(), read_sheet(&picture, false).unwrap());
            assert_eq!((a.width, a.height), (b.width, b.height));
            let off = a.pixels.iter().zip(&b.pixels).filter(|(x, y)| x.iter().zip(y.iter()).any(|(p, q)| p.abs_diff(*q) > 60)).count();
            assert!(off * 200 < a.pixels.len(), "{off} of {} pixels differ at {cm} cm", a.pixels.len());
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
