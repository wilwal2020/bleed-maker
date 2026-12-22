//! Finds the background layer of a PDF in a mail, so that it can be taken away before it is
//! brought in, and shows the file with and without it. Pictures are left as they are: only a
//! background that is a part of its own is taken away.

use std::path::Path;

use lopdf::Document;

use crate::{
    edit::{self, Edits},
    image_file::is_pdf,
    read::{Drawn, draw_page},
    sheet::Sheet,
    thumb::Thumb,
};

/// Pixels per inch of a page, for a small picture of it.
pub const SMALL: f64 = 36.0;

/// A small picture of a page, as it is, and without its background if it has one.
pub struct Look {
    pub plain: Thumb,
    pub bare: Option<Thumb>,
}

/// Takes the background of a file away, or brings it back.
pub fn take(file: &Path, away: bool) {
    edit::take_background(file, away);
}

/// Whether the background of a file is taken away now.
pub fn is_away(file: &Path) -> bool {
    edit::is_without_background(file)
}

/// The small pictures of a PDF of one page. Nothing for anything else.
pub fn look_at(file: &Path) -> Option<Look> {
    if !is_pdf(file) {
        return None;
    }
    let doc = crate::pdf::open(file).ok()?;
    // Only a single page can be brought in as it is. Those of more are looked at once they
    // are files of their own.
    let drawn = draw_page(&doc, None, false, SMALL, &Edits::default(), true).ok()?;
    let found = found_in(&drawn);
    let plain = Thumb::of_page(&drawn.sheet);
    if found.0.is_empty() {
        return Some(Look { plain, bare: None });
    }
    edit::found_background(file, found);
    Some(Look { plain, bare: without(&doc, None, &drawn).map(|sheet| Thumb::of_page(&sheet)) })
}

/// The parts of a page that are its background, and those that show it inside the artwork.
fn found_in(drawn: &Drawn) -> (Vec<usize>, Vec<usize>) {
    drawn.parts.as_ref().map(|parts| parts.background([drawn.sheet.width, drawn.sheet.height])).unwrap_or_default()
}

/// A small page again without its background, if it has one.
pub fn without(doc: &Document, page: Option<u32>, drawn: &Drawn) -> Option<Sheet> {
    let (hidden, holes) = found_in(drawn);
    if hidden.is_empty() {
        return None;
    }
    draw_page(doc, page, false, SMALL, &Edits { hidden, holes, ..Edits::default() }, false).ok().map(|drawn| drawn.sheet)
}

/// Takes the background of a PDF of one page away, if it has one, without a picture of it.
pub fn find_and_take(file: &Path) {
    let Ok(doc) = crate::pdf::open(file) else { return };
    if let Ok(drawn) = draw_page(&doc, None, false, SMALL, &Edits::default(), false) {
        edit::found_background(file, found_in(&drawn));
        take(file, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(name: &str, contents: &[u8]) -> std::path::PathBuf {
        let file = std::env::temp_dir().join(format!("bleed maker mail background {}-{name}", std::process::id()));
        std::fs::write(&file, contents).unwrap();
        file
    }

    /// A PDF of one page with these drawings.
    fn pdf(content: &str) -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 300] /Contents 4 0 R /Resources << >> >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut places = Vec::new();
        for (number, object) in objects.iter().enumerate() {
            places.push(out.len());
            out.extend(format!("{} 0 obj\n{object}\nendobj\n", number + 1).bytes());
        }
        let table = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        places.iter().for_each(|place| out.extend(format!("{place:010} 00000 n \n").bytes()));
        out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n", objects.len() + 1).bytes());
        out
    }

    #[test]
    fn a_background_layer_is_taken_away_and_brought_back() {
        let file = saved("sheet.pdf", &pdf("0 0.6 1 0 k 0 0 400 300 re f 1 1 0 0 k 120 80 160 140 re f"));
        let look = look_at(&file).unwrap();
        assert!(look.bare.is_some());
        take(&file, true);
        assert!(is_away(&file));
        take(&file, false);
        assert!(!is_away(&file) && edit::of(&file).is_empty());
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn pictures_and_pdfs_without_a_background_layer_are_left_alone() {
        let shapes = saved("shapes.pdf", &pdf("1 1 0 0 k 120 80 160 140 re f 0 0 0 1 k 10 10 50 50 re f"));
        assert!(look_at(&shapes).unwrap().bare.is_none());
        // A logo on white, as a picture: the white is no layer of its own.
        let picture = image::RgbaImage::from_fn(200, 100, |x, _| if (60..140).contains(&x) { image::Rgba([200, 20, 30, 255]) } else { image::Rgba([255; 4]) });
        let png = std::env::temp_dir().join(format!("bleed maker mail background {}-logo.png", std::process::id()));
        picture.save(&png).unwrap();
        assert!(look_at(&png).is_none());
        [shapes, png].iter().for_each(|file| std::fs::remove_file(file).unwrap());
    }
}
