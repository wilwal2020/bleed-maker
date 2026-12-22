//! Makes files out of a part of another file: one page of a PDF, or what was selected on
//! a sheet. Shapes stay shapes where that is possible.

use std::path::{Path, PathBuf};

use lopdf::{Dictionary, Document, Object, Stream};
use rayon::prelude::*;
use tiny_skia::{FillRule, PathBuilder, Transform};

use crate::{
    edit::{self, Edits},
    image_file,
    mail_background::{self, Look, SMALL},
    paste::place_for_piece,
    pdf,
    read::{draw_page, number, resolve},
    settings::short_name,
    sheet::{DPI, Sheet},
    thumb::Thumb,
    vector::Drawing,
    write,
};

/// Empty space around a piece, for its bleed, in millimetres.
const ROOM: f64 = 5.5;

fn failed(why: impl std::fmt::Display) -> String {
    format!("Couldn't keep this part: {why}")
}

// ------------------------------------------------------------------- pages

/// How many pages a PDF has. One if it can't be read, as that is told once it is opened.
pub fn count_pages(file: &Path) -> u32 {
    pdf::count_pages(file).map_or(1, |count| count.max(1))
}

/// A small picture of every page, as soon as it is there, and one without its background if
/// that is asked for. Stops once it gives false.
pub fn show_pages(file: &Path, bare: bool, mut show: impl FnMut(u32, Option<Look>) -> bool) {
    let Ok(doc) = pdf::open(file) else { return };
    for page in doc.get_pages().into_keys() {
        let drawn = crate::worker::unless_it_breaks(|| draw_page(&doc, Some(page), false, SMALL, &Edits::default(), false));
        let look = match drawn {
            Ok(drawn) => {
                let small = |mut sheet: Sheet| {
                    crate::bleed::paint_marks(&mut sheet);
                    Thumb::of_page(&sheet)
                };
                let without = || crate::worker::unless_it_breaks(|| Ok(mail_background::without(&doc, Some(page), &drawn))).ok().flatten();
                Some(Look { bare: bare.then(without).flatten().map(small), plain: small(drawn.sheet) })
            }
            // Only to choose by, so it need not be exact.
            Err(_) => drawn_by_windows(file, page).map(|plain| Look { plain, bare: None }),
        };
        if !show(page, look) {
            return;
        }
    }
}

/// A page drawn by Windows, which shows more than can be drawn exactly here, but only
/// on screen.
fn drawn_by_windows(file: &Path, page: u32) -> Option<Thumb> {
    use windows::{
        Data::Pdf::{PdfDocument, PdfPageRenderOptions},
        Storage::{
            StorageFile,
            Streams::{DataReader, InMemoryRandomAccessStream},
        },
        Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
        core::HSTRING,
    };
    /// Pixels on the long side, more than are shown so that it is smooth.
    const LONG: f64 = 560.0;
    let whole = std::path::absolute(file).ok()?;
    // SAFETY: undone below, on the same thread.
    let ready = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let drawn = (|| -> windows::core::Result<image::RgbaImage> {
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(whole.as_os_str()))?.join()?;
        let doc = PdfDocument::LoadFromFileAsync(&file)?.join()?;
        let page = doc.GetPage(page.saturating_sub(1))?;
        let size = page.Size()?;
        let scale = LONG / f64::from(size.Width.max(size.Height)).max(1.0);
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth((f64::from(size.Width) * scale).round().max(1.0) as u32)?;
        options.SetDestinationHeight((f64::from(size.Height) * scale).round().max(1.0) as u32)?;
        let stream = InMemoryRandomAccessStream::new()?;
        page.RenderWithOptionsToStreamAsync(&stream, &options)?.join()?;
        let length = stream.Size()? as u32;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(length)?.join()?;
        let mut bytes = vec![0; length as usize];
        reader.ReadBytes(&mut bytes)?;
        image::load_from_memory(&bytes).map(|picture| picture.to_rgba8()).map_err(|_| windows::core::Error::empty())
    })();
    if ready {
        // SAFETY: it was started above.
        unsafe { CoUninitialize() };
    }
    let picture = drawn.ok()?;
    Some(Thumb::of_page_pixels([picture.width() as usize, picture.height() as usize], picture.as_raw()))
}

/// Each of these pages as a file of its own.
pub fn take_pages(file: &Path, pages: &[u32]) -> Result<Vec<PathBuf>, String> {
    let doc = pdf::open(file)?;
    let all: Vec<u32> = doc.get_pages().into_keys().collect();
    let take = |&page: &u32| {
        let mut one = doc.clone();
        let others: Vec<u32> = all.iter().copied().filter(|other| *other != page).collect();
        one.delete_pages(&others);
        one.prune_objects();
        let to = place_for_piece(file, &format!("{} page {page}", short_name(file)), false).map_err(failed)?;
        one.save(&to).map_err(failed)?;
        Ok(to)
    };
    pages.iter().map(take).collect()
}

// -------------------------------------------------------------- selections

/// What is inside of this outline, as a file of its own. Its corners go from 0 to 1
/// across and down the picture.
pub fn separate(file: &Path, outline: &[[f32; 2]]) -> Result<PathBuf, String> {
    const NOTHING: &str = "There is nothing in the part you selected";
    let name = format!("{} part", short_name(file));
    let place = || place_for_piece(file, &name, true).map_err(failed);
    let save = |sheet: Sheet, dpi: f64| {
        let room = (ROOM / 25.4 * dpi).ceil() as usize;
        let piece = crop(&sheet, outline, room).ok_or(NOTHING)?;
        let to = place()?;
        write::save_artwork(&piece, dpi, &to).map_err(failed)?;
        Ok(to)
    };
    if image_file::is_image(file) {
        let opened = image_file::open(file)?;
        let dpi = opened.dpi;
        return save(opened.to_plain_sheet(true), dpi);
    }
    let (mut doc, edits) = (pdf::open(file)?, edit::of(file));
    let drawn = draw_page(&doc, None, true, DPI, &edits, false)?;
    let mut sheet = drawn.sheet;
    // What was deleted by hand is only on the picture.
    if drawn.shapes && edits.cut.points.is_empty() && edits.erased.is_empty() {
        let area = filled_area(&sheet, outline).ok_or(NOTHING)?;
        let room = (ROOM / 25.4 * DPI).ceil();
        let [left, top, right, bottom] = area.map(|v| v as f64);
        let size = [sheet.width as f64, sheet.height as f64];
        let page = [(left - room) / size[0], (top - room) / size[1], (right + room) / size[0], (bottom + room) / size[1]];
        cut_page(&mut doc, outline, page).ok_or("Can't read this PDF")?;
        let to = place()?;
        doc.save(&to).map_err(failed)?;
        // What was left out of it stays out.
        edit::set(&to, Edits { hidden: edits.hidden, holes: edits.holes, ..Edits::default() });
        return Ok(to);
    }
    let dpi = drawn.picture_dpi.unwrap_or(DPI).clamp(DPI, 1200.0).min((80e6 / sheet.pixels.len() as f64).sqrt() * DPI).max(DPI);
    if dpi > DPI * 1.03 {
        sheet = draw_page(&doc, None, true, dpi, &edits, false)?.sheet;
    }
    let judge = crate::read::judge(&doc, None, true, if dpi > DPI * 1.03 { dpi } else { DPI }, &edits);
    crate::read::cut_sheet_by(&mut sheet, judge.as_ref(), &edits, dpi / DPI);
    save(sheet, dpi)
}

/// How much of every pixel is inside of the outline.
fn inside(sheet: &Sheet, outline: &[[f32; 2]]) -> Option<tiny_skia::Mask> {
    let mut path = PathBuilder::new();
    for (i, &[x, y]) in outline.iter().enumerate() {
        let (x, y) = (x * sheet.width as f32, y * sheet.height as f32);
        if i == 0 { path.move_to(x, y) } else { path.line_to(x, y) }
    }
    path.close();
    let mut mask = tiny_skia::Mask::new(sheet.width as u32, sheet.height as u32)?;
    mask.fill_path(&path.finish()?, FillRule::Winding, true, Transform::identity());
    Some(mask)
}

fn area_of(sheet: &Sheet, mask: &tiny_skia::Mask) -> Option<[usize; 4]> {
    let wide = sheet.width;
    let rows = sheet.pixels.par_chunks(wide).zip(mask.data().par_chunks(wide)).enumerate().filter_map(|(y, (row, mask))| {
        let there = |x: &usize| row[*x][4] > 0 && mask[*x] > 0;
        let (left, right) = ((0..wide).find(there)?, (0..wide).rev().find(there)?);
        Some([left, y, right + 1, y + 1])
    });
    rows.reduce_with(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

/// Left, top, right and bottom of what there is inside of the outline.
fn filled_area(sheet: &Sheet, outline: &[[f32; 2]]) -> Option<[usize; 4]> {
    area_of(sheet, &inside(sheet, outline)?)
}

/// Only what is inside of the outline, with this much room around it.
fn crop(sheet: &Sheet, outline: &[[f32; 2]], room: usize) -> Option<Sheet> {
    let mask = inside(sheet, outline)?;
    let [left, top, right, bottom] = area_of(sheet, &mask)?;
    let mut piece = sheet.part(right - left + 2 * room, bottom - top + 2 * room);
    piece.profile.clone_from(&sheet.profile);
    let wide = piece.width;
    piece.pixels.par_chunks_mut(wide).skip(room).take(bottom - top).enumerate().for_each(|(y, row)| {
        let from = (top + y) * sheet.width + left;
        for (x, out) in row[room..room + right - left].iter_mut().enumerate() {
            let [c, m, y, k, opacity] = sheet.pixels[from + x];
            let opacity = (u32::from(opacity) * u32::from(mask.data()[from + x]) + 127) / 255;
            if opacity > 0 {
                *out = [c, m, y, k, opacity as u8];
            }
        }
    });
    Some(piece)
}

/// Makes the only page smaller, and leaves out everything outside of the outline. `area`
/// is the part that stays. Both go from 0 to 1 across and down the page.
fn cut_page(doc: &mut Document, outline: &[[f32; 2]], area: [f64; 4]) -> Option<()> {
    let id = *doc.get_pages().values().next()?;
    let mut node = doc.get_dictionary(id).ok()?;
    // It can have its size from something above it.
    let edges = loop {
        if let Ok(edges) = node.get(b"MediaBox") {
            break resolve(doc, edges).as_array().ok()?.iter().filter_map(|v| number(resolve(doc, v))).collect::<Vec<_>>();
        }
        node = resolve(doc, node.get(b"Parent").ok()?).as_dict().ok()?;
    };
    let &[a, b, c, d] = &edges[..] else { return None };
    let (left, top, wide, high) = (a.min(c), b.max(d), (c - a).abs(), (d - b).abs());
    let place = |x: f64, y: f64| (left + x * wide, top - y * high);
    // Nothing that was outside of the page may show up now.
    let mut before = format!("q\n{left:.4} {:.4} {wide:.4} {high:.4} re\nW n\n", top - high);
    for (i, &[x, y]) in outline.iter().enumerate() {
        let (x, y) = place(f64::from(x), f64::from(y));
        before += &format!("{x:.4} {y:.4} {}\n", if i == 0 { "m" } else { "l" });
    }
    before += "h\nW n\nq\n";
    let mut contents = vec![Object::Reference(doc.add_object(Stream::new(Dictionary::new(), before.into_bytes())))];
    contents.extend(doc.get_page_contents(id).into_iter().map(Object::Reference));
    contents.push(Object::Reference(doc.add_object(Stream::new(Dictionary::new(), b"\nQ\nQ\n".to_vec()))));
    let (from, to) = (place(area[0], area[3]), place(area[2], area[1]));
    let page = doc.get_dictionary_mut(id).ok()?;
    for name in ["CropBox", "TrimBox", "BleedBox", "ArtBox"] {
        page.remove(name.as_bytes());
    }
    page.set("MediaBox", [from.0, from.1, to.0, to.1].map(|v| Object::Real(v)).to_vec());
    page.set("Contents", contents);
    Some(())
}

/// The shapes an image was turned into, as a file of its own.
pub fn keep_drawing(file: &Path, drawing: &Drawing) -> Result<PathBuf, String> {
    let to = place_for_piece(file, &format!("{} vector", short_name(file)), false).map_err(failed)?;
    write::save_shapes(drawing, &to).map_err(failed)?;
    Ok(to)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        read::{Drawn, draw_sheet, read_sheet},
        settings::Saving,
    };

    pub const PAGE: &str = "0 1 0 0 k\n0 0 144 72 re\nf\n1 0 0 0 k\n10 10 30 30 re\nf\n0 0 1 0 k\n80 10 40 40 re\nf\n";

    /// A pink page with a blue and a yellow block on it, and more pages if there should be.
    pub fn pdf(name: &str, pages: &[&str]) -> PathBuf {
        let mut doc = Document::with_version("1.4");
        let tree = doc.new_object_id();
        let kids: Vec<Object> = pages
            .iter()
            .map(|page| {
                let contents = doc.add_object(Stream::new(Dictionary::new(), page.as_bytes().to_vec()));
                let mut page = Dictionary::new();
                page.set("Type", "Page");
                page.set("Parent", tree);
                page.set("Contents", contents);
                doc.add_object(page).into()
            })
            .collect();
        let mut root = Dictionary::new();
        root.set("Type", "Pages");
        root.set("Count", kids.len() as i64);
        root.set("Kids", kids);
        root.set("MediaBox", [0, 0, 144, 72].map(Object::Integer).to_vec());
        doc.objects.insert(tree, root.into());
        let mut catalog = Dictionary::new();
        catalog.set("Type", "Catalog");
        catalog.set("Pages", tree);
        let catalog = doc.add_object(catalog);
        doc.trailer.set("Root", catalog);
        let file = std::env::temp_dir().join(format!("bleed-maker-{name}-{}.pdf", std::process::id()));
        doc.save(&file).unwrap();
        file
    }

    #[test]
    fn pages_become_files() {
        let file = pdf("pages", &[PAGE, "1 0 0 0 k\n0 0 144 72 re\nf\n", "0 0 1 0 k\n0 0 72 72 re\nf\n"]);
        assert_eq!(count_pages(&file), 3);
        assert!(read_sheet(&file, false).is_err());
        let mut seen = Vec::new();
        // Only the first has something in front of its background.
        for bare in [false, true] {
            show_pages(&file, bare, |page, look| {
                seen.push((page, look.unwrap().bare.is_some()));
                true
            });
        }
        assert_eq!(seen, [(1, false), (2, false), (3, false), (1, true), (2, false), (3, false)]);
        let made = take_pages(&file, &[2, 3]).unwrap();
        let left = made.iter().map(|file| read_sheet(file, false).unwrap().pixels[150 * 600 + 500]).collect::<Vec<_>>();
        assert_eq!(left, [[255, 0, 0, 0, 255], [0; 5]]);
        assert!(made.iter().all(|file| count_pages(file) == 1));
        // What is made from them goes beside the PDF.
        assert!(Saving::default().place(&made[0], " bleed", 1).parent() == file.parent());
        made.iter().chain([&file]).for_each(|file| std::fs::remove_file(file).unwrap());
    }

    #[test]
    fn shapes_in_the_colour_of_the_background_go_with_it() {
        // Inside the blue block a small pink one, as if the background showed there.
        let hole = "0 1 0 0 k\n15 15 10 10 re\nf\n";
        let page = format!("{PAGE}{hole}0 1 0 0 K\n100 20 m 110 20 l S\n");
        let white = page.replacen("0 1 0 0 k", "0 0 0 0 k", 1).replace(hole, "0 0 0 0 k\n15 15 10 10 re\nf\n");
        for (page, found) in [(page, (vec![0], vec![3])), (white, (vec![0], Vec::new()))] {
            let file = pdf("alike", &[&page]);
            let doc = pdf::open(&file).unwrap();
            let Drawn { sheet, parts, .. } = draw_page(&doc, None, false, DPI, &Edits::default(), true).unwrap();
            assert_eq!(parts.unwrap().background([sheet.width, sheet.height]), found);
            // Where the small one was, nothing is left, not even the blue under it.
            let (hidden, holes) = found;
            let edits = Edits { hidden, holes, ..Edits::default() };
            let sheet = draw_page(&doc, None, false, DPI, &edits, false).unwrap().sheet;
            let at = |x: usize, y: usize| sheet.pixels[y * sheet.width + x];
            let inside = if edits.holes.is_empty() { [0, 0, 0, 0, 255] } else { [0; 5] };
            assert_eq!([at(5, 5), at(150, 150), at(83, 216)], [[0; 5], [255, 0, 0, 0, 255], inside]);
            std::fs::remove_file(&file).unwrap();
        }
    }

    #[test]
    fn the_background_of_a_pdf_can_be_left_out() {
        let file = pdf("parts", &[PAGE]);
        let doc = pdf::open(&file).unwrap();
        let Drawn { sheet, parts, .. } = draw_page(&doc, None, false, DPI, &Edits::default(), true).unwrap();
        let parts = parts.unwrap();
        assert_eq!((parts.list.len(), parts.background([sheet.width, sheet.height])), (3, (vec![0], Vec::new())));
        let at = |x: usize, y: usize| parts.at[y * sheet.width + x];
        assert_eq!([at(5, 5), at(100, 200), at(400, 200)], [0, 1, 2]);
        edit::set(&file, Edits { hidden: vec![0], ..Edits::default() });
        let sheet = draw_sheet(&file, false, DPI).unwrap().sheet;
        let at = |x: usize, y: usize| sheet.pixels[y * sheet.width + x];
        assert_eq!([at(5, 5), at(100, 200), at(400, 200)], [[0; 5], [255, 0, 0, 0, 255], [0, 0, 255, 0, 255]]);

        // A piece of it stays sharp, and has no background either.
        let left = [[0.0, 0.0], [0.4, 0.0], [0.4, 1.0], [0.0, 1.0]];
        let piece = separate(&file, &left).unwrap();
        let drawn = draw_sheet(&piece, false, DPI).unwrap();
        assert!(drawn.shapes);
        let room = (ROOM / 25.4 * DPI).ceil() as usize;
        assert!(drawn.sheet.width.abs_diff(125 + 2 * room) <= 2 && drawn.sheet.height.abs_diff(125 + 2 * room) <= 2);
        let filled = drawn.sheet.pixels.iter().filter(|pixel| pixel[4] > 200).count();
        assert!(filled.abs_diff(125 * 125) < 600 && drawn.sheet.pixels[0] == [0; 5], "{filled}");
        assert!(separate(&file, &[[0.45, 0.0], [0.5, 0.0], [0.5, 1.0]]).is_err());
        // With a background that was clicked away it becomes a picture.
        let cut = edit::Cut { points: vec![[0.01, 0.01]], ..edit::Cut::default() };
        edit::set(&file, Edits { cut, ..Edits::default() });
        let second = separate(&file, &left).unwrap();
        let drawn = draw_sheet(&second, false, DPI).unwrap();
        assert!(!drawn.shapes && second != piece);
        let filled = drawn.sheet.pixels.iter().filter(|pixel| pixel[4] > 200).count();
        assert!(filled.abs_diff(125 * 125) < 600, "{filled}");
        [file, piece, second].iter().for_each(|file| std::fs::remove_file(file).unwrap());
    }
}

#[cfg(test)]
mod every_page {
    /// Draws each page of the PDFs in LOOK_IN, a folder, and tells which can't be drawn.
    #[test]
    #[ignore = "needs real files"]
    fn every_page_can_be_shown() {
        let Ok(folder) = std::env::var("LOOK_IN") else { return };
        for file in std::fs::read_dir(folder).unwrap().flatten().map(|entry| entry.path()) {
            if !crate::image_file::is_pdf(&file) {
                continue;
            }
            let pages = super::count_pages(&file);
            let start = std::time::Instant::now();
            let doc = crate::pdf::open(&file);
            let Ok(doc) = doc else {
                println!("{}: can't open: {:?}", file.display(), doc.err());
                continue;
            };
            for page in doc.get_pages().into_keys() {
                let drawn = crate::worker::unless_it_breaks(|| super::draw_page(&doc, Some(page), false, 36.0, &crate::edit::Edits::default(), false));
                if drawn.is_err() && super::drawn_by_windows(&file, page).is_none() {
                    println!("{} page {page} can't be shown", file.display());
                }
            }
            if let Ok(out) = std::env::var("LOOK_OUT")
                && let Some(thumb) = super::drawn_by_windows(&file, 1)
            {
                let size = thumb.size();
                let mut picture = image::RgbaImage::new(size.x as u32, size.y as u32);
                for (x, y, pixel) in picture.enumerate_pixels_mut() {
                    pixel.0 = thumb.pixel(x as usize, y as usize);
                }
                picture.save(format!("{out}/{}.png", file.file_stem().unwrap().to_string_lossy())).unwrap();
            }
            println!("{}: {pages} pages in {:.1?}", file.file_name().unwrap().to_string_lossy(), start.elapsed());
        }
    }
}
