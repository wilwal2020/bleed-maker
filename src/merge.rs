//! Puts the artwork of several files side by side in one new PDF. Shapes stay shapes.

use std::path::{Path, PathBuf};

use lopdf::{Dictionary, Document, Object, Stream, dictionary};

use crate::{
    edit, image_file,
    pdf,
    read::{cut_sheet, draw_page, inherited, numbers},
    settings::short_name,
    sheet::DPI,
    write,
};

/// How the files are laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Arrange {
    Row,
    Grid,
    /// In rows, the tallest first, for the smallest sheet.
    Tallest,
}

impl Arrange {
    pub const ALL: [(Self, &str, &str); 3] = [
        (Self::Row, "In a row", "Side by side, from left to right"),
        (Self::Grid, "Grid", "In rows and columns, in the order of the list"),
        (Self::Tallest, "Tallest first", "In rows, the tallest first, so that the sheet is as small as can be"),
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Row => "row",
            Self::Grid => "grid",
            Self::Tallest => "tallest first",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Row, Self::Grid, Self::Tallest].into_iter().find(|way| way.name() == name)
    }
}

fn failed(why: impl std::fmt::Display) -> String {
    format!("Couldn't merge these files: {why}")
}

/// Where each of these sizes goes, left and top, with this much room between them.
pub fn arrange(sizes: &[[f64; 2]], way: Arrange, gap: f64) -> Vec<[f64; 2]> {
    let mut places = vec![[0.0; 2]; sizes.len()];
    match way {
        Arrange::Row => {
            let tallest = sizes.iter().map(|s| s[1]).fold(0.0, f64::max);
            let mut x = 0.0;
            for (place, size) in places.iter_mut().zip(sizes) {
                *place = [x, (tallest - size[1]) / 2.0];
                x += size[0] + gap;
            }
        }
        Arrange::Grid => {
            let columns = (sizes.len() as f64).sqrt().ceil().max(1.0) as usize;
            let rows = sizes.len().div_ceil(columns);
            let mut widths = vec![0.0f64; columns];
            let mut heights = vec![0.0f64; rows];
            for (at, size) in sizes.iter().enumerate() {
                widths[at % columns] = widths[at % columns].max(size[0]);
                heights[at / columns] = heights[at / columns].max(size[1]);
            }
            let start = |all: &[f64], to: usize| all[..to].iter().map(|v| v + gap).sum::<f64>();
            for (at, size) in sizes.iter().enumerate() {
                let (column, row) = (at % columns, at / columns);
                let x = start(&widths, column) + (widths[column] - size[0]) / 2.0;
                let y = start(&heights, row) + (heights[row] - size[1]) / 2.0;
                places[at] = [x, y];
            }
        }
        Arrange::Tallest => {
            let mut order: Vec<usize> = (0..sizes.len()).collect();
            order.sort_by(|&a, &b| sizes[b][1].total_cmp(&sizes[a][1]));
            // About square, but never narrower than the widest.
            let area: f64 = sizes.iter().map(|s| (s[0] + gap) * (s[1] + gap)).sum();
            let widest = sizes.iter().map(|s| s[0]).fold(0.0, f64::max);
            let wide = area.sqrt().max(widest);
            let (mut x, mut y, mut row) = (0.0, 0.0, 0.0f64);
            for at in order {
                let size = sizes[at];
                if x > 0.0 && x + size[0] > wide + 0.01 {
                    (x, y, row) = (0.0, y + row + gap, 0.0);
                }
                places[at] = [x, y];
                x += size[0] + gap;
                row = row.max(size[1]);
            }
        }
    }
    places
}

/// The first page of a file as a PDF of its own, with what was changed in the app.
fn as_pdf(file: &Path, temporary: &Path) -> Result<Document, String> {
    let edits = edit::of(file);
    if image_file::is_pdf(file) {
        let doc = pdf::open(file)?;
        if edits.is_empty() {
            return Ok(doc);
        }
        // Changes made by hand are only on a picture of it.
        let drawn = draw_page(&doc, doc.get_pages().keys().next().copied(), true, DPI, &edits, false)?;
        let mut sheet = drawn.sheet;
        cut_sheet(&mut sheet, &edits, 1.0);
        write::save_artwork(&sheet, DPI, temporary).map_err(failed)?;
    } else {
        let opened = image_file::open(file)?;
        let dpi = opened.dpi;
        write::save_artwork(&opened.to_plain_sheet(true), dpi, temporary).map_err(failed)?;
    }
    let doc = Document::load(temporary).map_err(failed);
    let _ = std::fs::remove_file(temporary);
    doc
}

/// A free name for the new file, next to the first one.
fn place_for(first: &Path) -> PathBuf {
    let folder = first.parent().unwrap_or(Path::new(""));
    let name = format!("{} merged", short_name(first));
    let names = (1..).map(|number| if number == 1 { format!("{name}.pdf") } else { format!("{name} {number}.pdf") });
    names.map(|name| folder.join(name)).find(|place| !place.exists()).expect("there is always a free number")
}

/// Merges the files into a new PDF next to the first one, with `gap` millimetres between them.
pub fn merge(files: &[PathBuf], way: Arrange, gap: f64) -> Result<PathBuf, String> {
    let first = files.first().ok_or("There are no files to merge")?;
    let mut out = Document::with_version("1.5");
    let mut parts = Vec::new();
    for (at, file) in files.iter().enumerate() {
        let temporary = std::env::temp_dir().join(format!("bleed maker merge {} {at}.pdf", std::process::id()));
        let named = |why: String| format!("{}: {why}", file.file_name().unwrap_or_default().to_string_lossy());
        let mut doc = as_pdf(file, &temporary).map_err(named)?;
        doc.renumber_objects_with(out.max_id + 1);
        let page_id = *doc.get_pages().values().next().ok_or_else(|| named("it has no pages".into()))?;
        let page = doc.get_dictionary(page_id).map_err(failed)?;
        let edges = inherited(&doc, page, b"MediaBox").map(|o| numbers(&doc, o)).unwrap_or_default();
        let [a, b, c, d] = edges[..] else { return Err(named("it has no page size".into())) };
        let unit = page.get(b"UserUnit").ok().and_then(crate::read::number).unwrap_or(1.0);
        let resources = match page.get(b"Resources").ok().or_else(|| inherited(&doc, page, b"Resources")) {
            Some(Object::Reference(id)) => Object::Reference(*id),
            Some(found) => found.clone(),
            None => Object::Dictionary(Dictionary::new()),
        };
        let content = doc.get_page_content(page_id);
        out.max_id = doc.max_id;
        out.objects.extend(doc.objects);
        let bbox = vec![a.min(c).into(), b.min(d).into(), a.max(c).into(), b.max(d).into()];
        let form = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => bbox,
            "Matrix" => vec![unit.into(), 0.into(), 0.into(), unit.into(), 0.into(), 0.into()],
            "Resources" => resources,
        };
        let mut form = Stream::new(form, content);
        let _ = form.compress();
        let id = out.add_object(form);
        let corner = [a.min(c) * unit, b.min(d) * unit];
        parts.push((id, corner, [(c - a).abs() * unit, (d - b).abs() * unit]));
    }
    let sizes: Vec<[f64; 2]> = parts.iter().map(|(.., size)| *size).collect();
    let places = arrange(&sizes, way, gap / 25.4 * 72.0);
    let wide = places.iter().zip(&sizes).map(|(p, s)| p[0] + s[0]).fold(0.0, f64::max);
    let high = places.iter().zip(&sizes).map(|(p, s)| p[1] + s[1]).fold(0.0, f64::max);
    let mut page = String::new();
    let mut forms = Dictionary::new();
    for (at, ((id, corner, size), place)) in parts.iter().zip(&places).enumerate() {
        // From the top down to PDF's from the bottom up.
        let (x, y) = (place[0] - corner[0], high - place[1] - size[1] - corner[1]);
        page += &format!("q 1 0 0 1 {x:.4} {y:.4} cm /M{at} Do Q\n");
        forms.set(format!("M{at}"), Object::Reference(*id));
    }
    let mut content = Stream::new(Dictionary::new(), page.into_bytes());
    let _ = content.compress();
    let content = out.add_object(content);
    let pages_id = out.new_object_id();
    let page = out.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), wide.into(), high.into()],
        "Resources" => dictionary! { "XObject" => forms },
        "Contents" => content,
    });
    out.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let catalog = out.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    out.trailer.set("Root", catalog);
    out.prune_objects();
    let to = place_for(first);
    out.save(&to).map_err(failed)?;
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_laid_out_without_overlapping() {
        let sizes = [[100.0, 50.0], [40.0, 80.0], [60.0, 20.0], [30.0, 30.0]];
        let apart = |places: &[[f64; 2]]| {
            let boxes: Vec<[f64; 4]> = places.iter().zip(&sizes).map(|(p, s)| [p[0], p[1], p[0] + s[0], p[1] + s[1]]).collect();
            boxes.iter().enumerate().all(|(i, a)| {
                boxes[i + 1..].iter().all(|b| a[2] + 9.99 <= b[0] || b[2] + 9.99 <= a[0] || a[3] + 9.99 <= b[1] || b[3] + 9.99 <= a[1])
            })
        };
        for (way, ..) in Arrange::ALL {
            let places = arrange(&sizes, way, 10.0);
            assert!(apart(&places), "{way:?} {places:?}");
            assert!(places.iter().all(|p| p[0] >= 0.0 && p[1] >= 0.0));
        }
        // In a row they are centred on one line.
        assert_eq!(arrange(&sizes, Arrange::Row, 10.0)[..2], [[0.0, 15.0], [110.0, 0.0]]);
        // The tallest starts the first row.
        assert_eq!(arrange(&sizes, Arrange::Tallest, 10.0)[1], [0.0, 0.0]);
    }

    #[test]
    fn pdfs_are_merged_into_one_page_with_their_shapes() {
        let folder = std::env::temp_dir().join(format!("bleed maker merge test {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut files = Vec::new();
        for (at, (w, h)) in [(100, 50), (40, 80)].into_iter().enumerate() {
            let mut doc = Document::with_version("1.4");
            crate::read::tests::page_with_size(&mut doc, [w, h], &format!("0 0 0 1 k 0 0 {w} {h} re f"));
            let file = folder.join(format!("logo {at}.pdf"));
            doc.save(&file).unwrap();
            files.push(file);
        }
        let made = merge(&files, Arrange::Row, 10.0 * 25.4 / 72.0).unwrap();
        assert_eq!(made, folder.join("logo 0 merged.pdf"));
        let doc = Document::load(&made).unwrap();
        let drawn = draw_page(&doc, None, false, 72.0, &edit::Edits::default(), false).unwrap();
        assert_eq!((drawn.sheet.width, drawn.sheet.height), (150, 80));
        // Both are there, with room between them.
        let at = |x: usize, y: usize| drawn.sheet.pixels[y * 150 + x][3];
        assert_eq!((at(50, 40), at(105, 40), at(130, 40), at(130, 2)), (255, 0, 255, 255));
        assert_eq!(at(50, 5), 0);
        for file in files.iter().chain([&made]) {
            std::fs::remove_file(file).unwrap();
        }
        std::fs::remove_dir(&folder).unwrap();
    }
}
