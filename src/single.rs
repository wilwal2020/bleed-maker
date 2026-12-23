//! One logo, made at any size on paper, with bleed that goes with that size.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use rayon::prelude::*;

use crate::ring::Ring;
use crate::{
    auto::auto_fix,
    bleed::{Fix, add_bleed, find_bad, find_shape, outline_colour},
    image_file,
    logos::Logos,
    lasso::{self, InPixels, Lasso, key_of, on_logo},
    outline::Solid,
    thumb::Thumb,
    preview::Preview,
    read::draw_sheet,
    settings::{MOST_SIZES, NewLogos},
    sheet::{DPI, Pixel, Sheet},
    trace::{Segment, trace_mask},
    worker::{self, Mask, Suspect, is_ours, pixels},
};

/// The most bleed a logo can get, in millimetres. More than on a sheet, as a logo can
/// be large.
pub const WIDEST: f32 = 10.0;
/// The smallest and the largest logo, in centimetres.
pub const SMALLEST: f32 = 0.5;
pub const LARGEST: f32 = 200.0;
/// Most pixels that the result can have.
const MOST: f64 = 80_000_000.0;
/// The most pixels the size the others are made like gets from the size in the file, so
/// that the old work computer stays quick.
const BASE_PIXELS: f64 = 16_000_000.0;
/// Shapes in a PDF are drawn with about this many pixels, to look sharp up close.
const SHARP: f64 = 16_000_000.0;
/// Scales closer to 1 than this aren't worth changing every pixel for.
const SAME: f64 = 0.003;

/// How large the logo should be, and how wide its bleed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    /// Whether it is the height that is given, or else the width. That of the logo
    /// itself, without its bleed or the empty space around it.
    pub tall: bool,
    pub cm: f32,
    /// In millimetres.
    pub bleed: f32,
}

impl Size {
    /// What it is called, also in the names of files.
    pub fn name(&self) -> String {
        format!("{} cm {}", short(self.cm), if self.tall { "tall" } else { "wide" })
    }

    /// The same way round for something with this many pixels of the result.
    pub fn of_pixels(&self, pixels: usize) -> Self {
        Self { cm: ((pixels as f64 / DPI * 2.54) as f32).max(0.1), ..*self }
    }

    /// In pixels of the result.
    fn pixels(&self) -> f64 {
        f64::from(self.cm) / 2.54 * DPI
    }
}

/// With one decimal, unless that is a zero.
pub fn short(v: f32) -> String {
    let text = format!("{v:.1}");
    text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
}

/// Everything that can be chosen for one result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choices {
    pub size: Size,
    /// What to do differently at the edge, for every part of the logo.
    pub fix: Fix,
    /// No empty space around the logo and its bleed.
    pub trim: bool,
    /// The largest size of the logo, when this one is smaller: its bleed is made like
    /// that one's and made smaller, so that every size looks the same.
    pub like: Option<Size>,
    /// What tells apart the lassos and the parts with settings of their own, from
    /// `key_of`.
    pub extra: u64,
    /// An outline around the whole logo, from Touch-up. It is part of the artwork, so the
    /// bleed and the mask path go around it.
    pub ring: Option<Ring>,
}

impl Choices {
    /// The same for the largest size.
    pub fn of_largest(&self) -> Option<Self> {
        self.like.filter(|like| *like != self.size).map(|size| Self { size, like: None, ..*self })
    }
}

/// A logo the way it is in its file.
pub struct Source {
    /// The PDF to draw it from again at another size.
    pdf: Option<PathBuf>,
    keep_rgb: bool,
    /// Where registration marks were, at the usual number of pixels per inch. They
    /// don't belong to the logo.
    marks: Vec<(usize, usize)>,
    pub preview: Arc<Preview>,
    /// Left, top, right and bottom of the logo.
    pub logo: [usize; 4],
    /// Pixels per inch at the size it has in the file.
    dpi: f64,
    /// The same for the pictures in it. Nothing for shapes, which are sharp at any size.
    of_pictures: Option<f64>,
}

impl Source {
    pub fn open(file: &Path, keep_rgb: bool) -> Result<Self, String> {
        if is_ours(file) {
            return Err("This file was made by this app. Use the original artwork instead".into());
        }
        let (mut marks, mut pdf) = (Vec::new(), None);
        let (sheet, dpi, of_pictures) = if image_file::is_image(file) {
            let opened = image_file::open(file)?;
            let dpi = opened.dpi;
            (opened.to_plain_sheet(keep_rgb), dpi, Some(dpi))
        } else {
            let mut drawn = draw_sheet(file, keep_rgb, DPI)?;
            let wide = drawn.sheet.width;
            marks.extend(drawn.sheet.marks.iter().map(|(at, _)| (at % wide, at / wide)));
            let count = drawn.sheet.pixels.len() as f64;
            let wanted = if drawn.shapes { (SHARP / count).sqrt() * DPI } else { drawn.picture_dpi.unwrap_or(DPI) };
            let dpi = wanted.min((MOST / count).sqrt() * DPI).clamp(DPI, 1200.0);
            let of_pictures = drawn.picture_dpi.filter(|_| !drawn.shapes);
            pdf = Some(file.to_owned());
            if dpi > DPI * 1.03 {
                drawn = draw_sheet(file, keep_rgb, dpi)?;
                wipe(&mut drawn.sheet, &marks, dpi);
                (drawn.sheet, dpi, of_pictures)
            } else {
                (drawn.sheet, DPI, of_pictures)
            }
        };
        let logo = find_logo(&sheet).ok_or("There is nothing in this file to add bleed to")?;
        let sheet = Sheet { marks: Vec::new(), under_marks: Vec::new(), ..sheet };
        Ok(Self { pdf, keep_rgb, marks, preview: Arc::new(Preview::new(sheet)), logo, dpi, of_pictures })
    }

    /// Pixels per inch at the size it has in the file.
    pub fn dpi(&self) -> f64 {
        self.dpi
    }

    /// Whether it was drawn from a PDF, an Illustrator file or an EPS.
    pub fn is_drawn(&self) -> bool {
        self.pdf.is_some()
    }

    /// Width and height of the logo in its file.
    fn logo_size(&self) -> [f64; 2] {
        [self.logo[2] - self.logo[0], self.logo[3] - self.logo[1]].map(|v| v as f64)
    }

    /// The size that fits a wish: a width, a height, or the largest that fits in both.
    pub fn fitting(&self, width: Option<f32>, height: Option<f32>, bleed: f32, trim: bool) -> Size {
        let sides = self.logo_size();
        let (tall, cm) = match (width, height) {
            (Some(w), Some(h)) => {
                let tall = f64::from(h) / sides[1] < f64::from(w) / sides[0];
                (tall, if tall { h } else { w })
            }
            (None, Some(h)) => (true, h),
            (Some(w), None) => (false, w),
            (None, None) => (false, 10.0),
        };
        let (least, most) = self.sizes(tall, trim);
        Size { tall, cm: cm.clamp(least, most), bleed }
    }

    /// The size it has in its file, or the closest to that.
    pub fn own_size(&self, tall: bool, bleed: f32, trim: bool) -> Size {
        let cm = (self.logo_size()[usize::from(tall)] / self.dpi * 2.54) as f32;
        let (least, most) = self.sizes(tall, trim);
        Size { tall, cm: cm.clamp(least, most), bleed }
    }

    /// The size the path and the bleed of every size are made at, the largest of them all
    /// made smaller: the size the logo has in its file, when that is larger than `largest`,
    /// so that one small size also gets every detail of the path. Not past `BASE_PIXELS`,
    /// as it takes time to make, and never smaller than `largest`.
    pub fn base_size(&self, largest: Size) -> Size {
        let own = self.own_size(largest.tall, largest.bleed, true);
        let pixels = |size: Size| {
            let [wide, high] = self.both_sides(size).map(|cm| f64::from(cm) / 2.54 * DPI);
            wide * high
        };
        let most = (BASE_PIXELS / pixels(own)).sqrt().min(1.0);
        let cm = (own.cm * most as f32).max(largest.cm);
        if cm > largest.cm + 0.05 { Size { cm, ..own } } else { largest }
    }

    /// A logo found in a picture, at the usual pixels per inch.
    #[cfg(test)]
    pub fn for_tests(sheet: Sheet) -> Self {
        let logo = find_logo(&sheet).expect("a logo");
        Source { pdf: None, keep_rgb: false, marks: Vec::new(), preview: Arc::new(Preview::new(sheet)), logo, dpi: DPI, of_pictures: Some(DPI) }
    }

    /// The size a logo gets for this number, counted from zero. `before` is the one before
    /// that.
    pub fn new_size(&self, new: &NewLogos, number: usize, before: Option<Size>, trim: bool) -> Size {
        let wanted = new.sizes[number.min(MOST_SIZES - 1)];
        let (least, most) = self.sizes(wanted.tall, trim);
        let cm = match before {
            _ if wanted.fixed => wanted.cm,
            None => return self.own_size(wanted.tall, wanted.bleed, trim),
            Some(before) => {
                // Half of that one, on a whole number if possible.
                let before = self.both_sides(before)[usize::from(wanted.tall)];
                if before >= 4.0 { (before / 2.0).round() } else { before / 2.0 }
            }
        };
        Size { tall: wanted.tall, cm: cm.clamp(least, most), bleed: wanted.bleed }
    }

    /// The sizes a logo starts with.
    pub fn first_sizes(&self, new: &NewLogos, trim: bool) -> Vec<Size> {
        let mut sizes: Vec<Size> = Vec::new();
        for number in 0..new.count {
            sizes.push(self.new_size(new, number, sizes.last().copied(), trim));
        }
        sizes
    }

    /// Width and height of the logo in centimetres when made like this.
    pub fn both_sides(&self, size: Size) -> [f32; 2] {
        let sides = self.logo_size();
        let times = f64::from(size.cm) / sides[usize::from(size.tall)];
        sides.map(|side| (side * times) as f32)
    }

    /// The smallest and the largest it can be made, in centimetres.
    pub fn sizes(&self, tall: bool, trim: bool) -> (f32, f32) {
        let sides = self.logo_size();
        let sheet = self.preview.sheet();
        let whole = if trim { sides } else { [sheet.width as f64, sheet.height as f64] };
        let times = (MOST / (whole[0] * whole[1])).sqrt();
        let most = (sides[usize::from(tall)] * times / DPI * 2.54) as f32;
        // Rounded down, so that it can be typed.
        (SMALLEST, ((most * 10.0).floor() / 10.0).clamp(SMALLEST, LARGEST))
    }

    /// How many pixels there really are per inch at this size. Nothing for shapes.
    pub fn sharpness(&self, size: Size) -> Option<f64> {
        let own = self.logo_size()[usize::from(size.tall)] / self.dpi;
        Some(self.of_pictures? * own / (f64::from(size.cm) / 2.54))
    }

    /// The colour that most of the edge inside a lasso has.
    pub fn edge_colour(&self, points: &[[f32; 2]]) -> Option<[u8; 3]> {
        lasso::edge_colour(self.preview.sheet(), &on_logo(points, self.logo))
    }

    /// The logo at the chosen size, on a page with room for its bleed, where it is on that,
    /// and where the page of the file is on it, as `write::Vector` has it: pixels for a point
    /// of the page, and where its top left corner is.
    pub fn place_on_page(&self, choices: &Choices) -> Result<(Sheet, [usize; 4], [f64; 3]), String> {
        let mut dpi = self.dpi;
        let own_size = self.logo_size();
        let mut times = choices.size.pixels() / own_size[usize::from(choices.size.tall)];
        // The size is that of the logo with its outline, so the logo is that much smaller.
        if let Some(ring) = choices.ring {
            times *= match ring.width {
                crate::ring::Width::Share(share) => {
                    let shorter = own_size[0].min(own_size[1]) / own_size[usize::from(choices.size.tall)];
                    1.0 / (1.0 + 2.0 * f64::from(share) / 100.0 * shorter)
                }
                crate::ring::Width::Millimetres(mm) => {
                    let all = choices.size.pixels();
                    ((all - 2.0 * f64::from(mm) / 25.4 * DPI) / all).max(0.1)
                }
            };
        }
        let mut logo = self.logo.map(|v| v as f64);
        let again;
        let own = self.preview.sheet();
        let mut sheet = own;
        if let Some(pdf) = &self.pdf
            && (times - 1.0).abs() > SAME
        {
            // As many pixels as needed, or as many as there is room for.
            let more = times.min((MOST / own.pixels.len() as f64).sqrt().max(1.0));
            let mut drawn = draw_sheet(pdf, self.keep_rgb, self.dpi * more)?.sheet;
            wipe(&mut drawn, &self.marks, self.dpi * more);
            again = drawn;
            sheet = &again;
            logo = logo.map(|v| v * more);
            times /= more;
            dpi *= more;
        }
        if (times - 1.0).abs() < SAME {
            times = 1.0;
            logo = logo.map(f64::round);
        }
        let bleed = pixels(choices.size.bleed).ceil();
        let [left, top, right, bottom] = logo.map(|v| v * times);
        // The outline is as wide as it is at this size, and needs room too.
        let at_size = [left, top, right, bottom].map(|v| v.max(0.0) as usize);
        let ring = choices.ring.map(|ring| (ring, ring.pixels(at_size, DPI)));
        let outline = ring.map_or(0.0, |(_, wide)| f64::from(wide).ceil() + 1.0);
        // A little more, as edges can end up a pixel further out.
        let need = f64::from(bleed) + 4.0 + outline;
        let whole = [sheet.width, sheet.height].map(|v| (v as f64 * times).round());
        // Where the page starts, counted from that of the file, and its size.
        let (from, size) = if choices.trim {
            let size = [right - left, bottom - top].map(|v| v.ceil() + 2.0 * need);
            ([left - need, top - need], size)
        } else {
            // The same on every side, so that the middle stays the middle.
            let closest = left.min(top).min(whole[0] - right).min(whole[1] - bottom);
            let grow = (need - closest).max(0.0).ceil();
            ([-grow, -grow], whole.map(|v| v + 2.0 * grow))
        };
        let mut placed = resample(sheet, times, from.map(|v| v / times), size.map(|v| v as usize));
        if let Some((ring, wide)) = &ring {
            crate::ring::paint(&mut placed, ring, *wide);
        }
        let logo = find_logo(&placed).ok_or("The logo is too thin for this size")?;
        let page = [dpi / 72.0 * times, -from[0], -from[1]];
        if !choices.trim {
            return Ok((placed, logo, page));
        }
        let bleed = bleed as usize;
        let [left, top] = [logo[0], logo[1]].map(|v| v.saturating_sub(bleed));
        let area = [left, top, (logo[2] + bleed).min(placed.width), (logo[3] + bleed).min(placed.height)];
        let page = [page[0], page[1] - left as f64, page[2] - top as f64];
        Ok((cut(&placed, area), [logo[0] - left, logo[1] - top, logo[2] - left, logo[3] - top], page))
    }
}

/// What came out, and the choices it was made with.
#[derive(Clone)]
pub struct Made {
    pub choices: Choices,
    pub after: Arc<Preview>,
    pub mask: Mask,
    /// Where the logo itself is on the page.
    pub logo: [usize; 4],
    /// Where the page of the file is on it, as `write::Vector` has it.
    pub page: [f64; 3],
    /// Its parts, to click one, and which part of the largest size each one is.
    pub logos: Arc<Logos>,
    pub to_largest: Vec<Option<usize>>,
}

/// A logo at one of its sizes, before it gets bleed.
pub struct Placed {
    size: Size,
    trim: bool,
    ring: Option<Ring>,
    sheet: Sheet,
    logo: [usize; 4],
    page: [f64; 3],
    /// Only traced once it is asked for: a smaller size has the path of the largest.
    mask: OnceLock<Mask>,
    pub logos: Arc<Logos>,
}

impl Placed {
    pub fn new(source: &Source, choices: &Choices) -> Result<Self, String> {
        let (sheet, logo, page) = source.place_on_page(choices)?;
        let logos = Arc::new(Logos::find(&sheet));
        Ok(Self { size: choices.size, trim: choices.trim, ring: choices.ring, sheet, logo, page, mask: OnceLock::new(), logos })
    }

    fn mask(&self) -> &Mask {
        self.mask.get_or_init(|| Arc::new(trace_mask(&self.sheet)))
    }

    /// Before it gets bleed.
    pub fn sheet(&self) -> &Sheet {
        &self.sheet
    }

    /// Whether it is the one for these choices. What is done at the edge makes no
    /// difference.
    pub fn fits(&self, choices: &Choices) -> bool {
        (self.size, self.trim, self.ring) == (choices.size, choices.trim, choices.ring)
    }

    pub fn pixels(&self) -> usize {
        self.sheet.pixels.len()
    }

    pub fn make(&self, choices: &Choices, extra: &Extra) -> Made {
        let bled = || Preview::new(self.with_bleed(pixels(choices.size.bleed), choices.fix, extra, &Some, 1.0));
        let (mask, after) = rayon::join(|| self.mask().clone(), bled);
        self.made(choices, after, mask, &Some)
    }

    /// Its sheet with this much bleed, in pixels, and this fix. `to_largest` gives the part of
    /// the largest size that a part is, for its own settings, and what counts in pixels is
    /// this many times as large.
    fn with_bleed(&self, width: f32, fix: Fix, extra: &Extra, to_largest: &(dyn Fn(usize) -> Option<usize> + Sync), times: f64) -> Sheet {
        let mut sheet = self.sheet.clone();
        add_bleed(&mut sheet, width, &self.logos, &self.fixes(fix, &extra.parts, to_largest, times));
        self.add_lassos(&mut sheet, width, &extra.lassos, times);
        sheet
    }

    fn made(&self, choices: &Choices, after: Preview, mask: Mask, to_largest: &(dyn Fn(usize) -> Option<usize> + Sync)) -> Made {
        let to_largest = (0..self.logos.count()).map(to_largest).collect();
        Made { choices: *choices, after: Arc::new(after), mask, logo: self.logo, page: self.page, logos: self.logos.clone(), to_largest }
    }

    /// Gives what is inside each lasso an outline of one colour, also in the bleed.
    fn add_lassos(&self, sheet: &mut Sheet, width: f32, lassos: &[Lasso], times: f64) {
        let lassos: Vec<InPixels> = lassos.iter().map(|lasso| (lasso.on(self.logo), Solid { choke: fewer(lasso.solid.choke, times), ..lasso.solid })).collect();
        lasso::paint(sheet, &self.sheet, width, &lassos);
    }

    /// The fix for every part of the logo: its own, or else `fix`.
    fn fixes(&self, fix: Fix, parts: &[Fix], to_largest: &(dyn Fn(usize) -> Option<usize> + Sync), times: f64) -> Vec<Fix> {
        let of = |logo: usize| {
            let own = to_largest(logo).and_then(|large| parts.iter().find(|part| part.logo == large));
            Fix { logo, ..own.map_or(fix, |own| scaled(*own, times)) }
        };
        (0..self.logos.count()).map(of).filter(|fix| *fix != Fix::nothing(fix.logo)).collect()
    }

    /// Made with the bleed of a larger size of the same logo, made smaller, so that both
    /// look the same. What is done at the edge counts in pixels of the large one, so it
    /// is done to as much of the logo at every size. Everything that it changes, and the
    /// bleed, come from the large one. How far the bleed reaches stays its own.
    pub fn make_like(&self, large: &Placed, choices: &Choices, extra: &Extra) -> Made {
        let [sl, st, sr, sb] = self.logo.map(|v| v as f64);
        let [ll, lt, lr, lb] = large.logo.map(|v| v as f64);
        if sr - sl < 2.0 || sb - st < 2.0 || lr - ll < 2.0 {
            return self.make(choices, extra);
        }
        let (rx, ry) = ((lr - ll) / (sr - sl), (lb - lt) / (sb - st));
        // The part of the large one in the same place.
        let middle = |[l, t, r, b]: [usize; 4]| [(l + r) as f64 / 2.0, (t + b) as f64 / 2.0];
        let large_middles: Vec<[f64; 2]> = (0..large.logos.count()).map(|logo| middle(large.logos.area(logo))).collect();
        let to_largest = |logo: usize| {
            let [x, y] = middle(self.logos.area(logo));
            let [x, y] = [ll + (x - sl) * rx, lt + (y - st) * ry];
            let distance = |at: &[f64; 2]| (at[0] - x).hypot(at[1] - y);
            (0..large_middles.len()).min_by(|a, b| distance(&large_middles[*a]).total_cmp(&distance(&large_middles[*b])))
        };
        // The bleed of the large one is as wide as this one's, in its own pixels.
        let width = pixels(choices.size.bleed);
        let small = || self.with_bleed(width, scaled(choices.fix, 1.0 / rx), extra, &to_largest, 1.0 / rx);
        let wide = || large.with_bleed(width * rx as f32, choices.fix, extra, &Some, 1.0);
        let ((mut sheet, wide), large_mask) = rayon::join(|| rayon::join(small, wide), || large.mask());
        // The path is that of the large one too, made smaller, so that a small size keeps
        // all that the large one has, also details too small to trace at its own size.
        let place = |[x, y]: [f64; 2]| [sl + (x - ll) / rx, st + (y - lt) / ry];
        let smaller = |shape: &crate::trace::Shape| crate::trace::Shape {
            start: place(shape.start),
            segments: shape
                .segments
                .iter()
                .map(|segment| match *segment {
                    Segment::Line(to) => Segment::Line(place(to)),
                    Segment::Curve(a, b, to) => Segment::Curve(place(a), place(b), place(to)),
                })
                .collect(),
        };
        let mask = Arc::new(large_mask.iter().map(smaller).collect());
        let (w, lw, lh) = (sheet.width, wide.width, wide.height);
        let own = &self.sheet.pixels;
        let at_edge = choices.fix.clean > 0 || choices.fix.skip > 0 || choices.fix.solid.is_some() || !extra.lassos.is_empty() || !extra.parts.is_empty();
        // How many points across each pixel to look at in the large one, for how much of it
        // the large one covers.
        let steps = (rx.max(ry).ceil() as usize).clamp(1, 4);
        sheet.pixels.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, pixel) in row.iter_mut().enumerate() {
                let was = own[y * w + x];
                let at = |fx: f64, fy: f64| {
                    let (bx, by) = (ll + (x as f64 + fx - sl) * rx, lt + (y as f64 + fy - st) * ry);
                    (bx >= 0.0 && by >= 0.0 && bx < lw as f64 && by < lh as f64).then(|| wide.pixels[by as usize * lw + bx as usize])
                };
                // How much of this pixel the large one covers, and a colour it has there.
                let (mut covered, mut colour) = (0u32, None);
                for sy in 0..steps {
                    for sx in 0..steps {
                        let Some(there) = at((sx as f64 + 0.5) / steps as f64, (sy as f64 + 0.5) / steps as f64) else { continue };
                        covered += u32::from(there[4]);
                        if there[4] > 0 && colour.is_none() {
                            colour = Some(there);
                        }
                    }
                }
                let covered = (covered / (steps * steps) as u32) as u8;
                // The nearest one, so that the colours stay real colours.
                let middle = at(0.5, 0.5).filter(|there| there[4] > 0).or(colour);
                if was[4] > 0 && !(at_edge && *pixel != was) {
                    // The artwork stays, but a detail too faint here to get bleed of its
                    // own is as solid as the large one has it, as its path goes round it.
                    pixel[4] = pixel[4].max(covered);
                    continue;
                }
                let Some(there) = middle else { continue };
                if pixel[4] == 0 && covered == 0 {
                    continue;
                }
                // The bleed, and what was changed at the edge, in the colours of the large
                // one, and also where only the large one has it, round such details.
                pixel[..4].copy_from_slice(&there[..4]);
                pixel[4] = pixel[4].max(covered);
            }
        });
        // It is large, and the preview needs room as well.
        drop(wide);
        self.made(choices, Preview::new(sheet), mask, &to_largest)
    }

    /// The part of the logo that matters most: the one with the worst bleed, or else the
    /// largest.
    fn main_part(&self) -> usize {
        let size = |logo: usize| {
            let [left, top, right, bottom] = self.logos.area(logo);
            (right - left) * (bottom - top)
        };
        let worst = find_bad(&self.sheet, &self.logos).first().map(|bad| bad.logo);
        worst.unwrap_or_else(|| (0..self.logos.count()).max_by_key(|&logo| size(logo)).unwrap_or(0))
    }

    /// The parts whose bleed will have streaks, as the bar with bad bleed has them, and a
    /// small picture of all of it.
    pub fn suspects(&self) -> (Vec<Suspect>, Thumb) {
        (worker::suspects_of(&self.sheet, &self.logos), Thumb::of_sheet(&self.sheet))
    }

    /// Left, top, right and bottom of the logo.
    pub fn logo(&self) -> [usize; 4] {
        self.logo
    }

    /// The settings that take the streaks out of its bleed, if it has any.
    pub fn auto_fix(&self) -> Option<Fix> {
        let fix = auto_fix(&self.sheet, [0, 0], pixels(self.size.bleed), &self.logos, self.main_part())?;
        Some(Fix { logo: 0, ..fix })
    }

    /// The same for one part of the logo, counted in its parts.
    pub fn auto_fix_part(&self, part: usize) -> Option<Fix> {
        let fix = auto_fix(&self.sheet, [0, 0], pixels(self.size.bleed), &self.logos, part)?;
        Some(Fix { logo: part, lasso: 0, ..fix })
    }

    /// The colour that most of its edge has.
    pub fn outline(&self) -> [u8; 3] {
        outline_colour(&self.sheet, [0, 0], &self.logos, self.main_part())
    }
}

/// A fix for a logo this many times as large: what counts in pixels counts that many
/// more. What is there stays at least one pixel.
pub fn scaled(fix: Fix, times: f64) -> Fix {
    let solid = fix.solid.map(|solid| Solid { choke: fewer(solid.choke, times), ..solid });
    Fix { clean: fewer(fix.clean, times), skip: fewer(fix.skip, times), solid, ..fix }
}

/// A number of pixels this many times as large, which stays at least one if it was.
fn fewer(v: usize, times: f64) -> usize {
    if v == 0 { 0 } else { ((v as f64 * times).round() as usize).max(1) }
}

#[cfg(test)]
pub fn make(source: &Source, choices: &Choices, extra: &Extra) -> Result<Made, String> {
    let own = Placed::new(source, choices)?;
    match choices.of_largest() {
        Some(largest) => Ok(own.make_like(&Placed::new(source, &largest)?, choices, extra)),
        None => Ok(own.make(choices, extra)),
    }
}

/// What a logo gets besides the fix of its size: lassos, and settings of their own for
/// some of its parts, counted on the largest size.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extra {
    pub lassos: Vec<Lasso>,
    pub parts: Vec<Fix>,
    /// Logos that are saved in one group, when each is in a group of its own: a place in
    /// each, from 0 to 1 across and down the logo, so that it is the same at every size.
    /// Only for saving, so not part of what makes the bleed.
    pub joins: Vec<Vec<[f32; 2]>>,
}

impl Extra {
    /// The joins, as places on a sheet whose logo is here.
    pub fn joins_on(&self, logo: [usize; 4]) -> Vec<Vec<[usize; 2]>> {
        let [left, top, right, bottom] = logo.map(|v| v as f32);
        let at = |[x, y]: [f32; 2]| [(left + x * (right - left)).max(0.0) as usize, (top + y * (bottom - top)).max(0.0) as usize];
        self.joins.iter().map(|join| join.iter().map(|&place| at(place)).collect()).collect()
    }

    /// What tells this apart from others, nothing for nothing.
    pub fn key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        if self.parts.is_empty() {
            return key_of(&self.lassos);
        }
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        key_of(&self.lassos).hash(&mut hash);
        format!("{:?}", self.parts).hash(&mut hash);
        hash.finish() | 1
    }
}

/// Left, top, right and bottom of everything that gets bleed.
fn find_logo(sheet: &Sheet) -> Option<[usize; 4]> {
    let shape = find_shape(sheet);
    let rows = shape.par_chunks(sheet.width).enumerate().filter_map(|(y, row)| {
        let (left, right) = (row.iter().position(|&on| on)?, row.iter().rposition(|&on| on)?);
        Some([left, y, right + 1, y + 1])
    });
    rows.reduce_with(around_both)
}

/// Left, top, right and bottom of everything on a sheet, also registration marks.
pub fn visible_area(sheet: &Sheet) -> Option<[usize; 4]> {
    let rows = sheet.pixels.par_chunks(sheet.width).enumerate().filter_map(|(y, row)| {
        let on = |pixel: &Pixel| pixel[4] > 0;
        Some([row.iter().position(on)?, y, row.iter().rposition(on)? + 1, y + 1])
    });
    rows.reduce_with(around_both)
}

pub fn around_both(a: [usize; 4], b: [usize; 4]) -> [usize; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// Only this part of a sheet, given as left, top, right and bottom.
pub fn cut(sheet: &Sheet, [left, top, right, bottom]: [usize; 4]) -> Sheet {
    let mut part = sheet.part(right - left, bottom - top);
    part.profile.clone_from(&sheet.profile);
    let rows = part.pixels.par_chunks_mut(right - left).enumerate();
    rows.for_each(|(y, row)| row.copy_from_slice(&sheet.pixels[(top + y) * sheet.width + left..][..row.len()]));
    part
}

/// Takes the registration marks off a sheet that was drawn with this many pixels per inch.
fn wipe(sheet: &mut Sheet, marks: &[(usize, usize)], dpi: f64) {
    let times = dpi / DPI;
    let range = |at: usize, size: usize| {
        let from = (at as f64 * times).floor() as usize;
        from.saturating_sub(1)..(((at + 1) as f64 * times).ceil() as usize + 1).min(size)
    };
    let wide = sheet.width;
    for &(x, y) in marks {
        for row in range(y, sheet.height) {
            sheet.pixels[row * wide..][range(x, wide)].fill([0; 5]);
        }
    }
}

/// Which pixels along one axis make up a new one, and how much of each.
fn share(centre: f64, times: f64, size: usize) -> (usize, Vec<f32>) {
    // When it gets smaller every pixel should count.
    let spread = (1.0 / times).max(1.0);
    let smaller = times < 1.0;
    let reach = if smaller { spread } else { 2.0 };
    let nearest = (centre - 0.5).round();
    if times == 1.0 && (centre - 0.5 - nearest).abs() < 0.001 {
        let inside = nearest >= 0.0 && (nearest as usize) < size;
        return if inside { (nearest as usize, vec![1.0]) } else { (0, Vec::new()) };
    }
    let (mut first, mut amounts, mut total) = (0, Vec::new(), 0.0);
    let mut at = (centre - reach - 0.5).ceil();
    while at <= centre + reach - 0.5 {
        let far = ((at + 0.5 - centre) / spread).abs();
        let amount = match far {
            _ if smaller => 1.0 - far,
            ..1.0 => 1.5 * far.powi(3) - 2.5 * far * far + 1.0,
            _ => -0.5 * far.powi(3) + 2.5 * far * far - 4.0 * far + 2.0,
        };
        total += amount;
        if at >= 0.0 && (at as usize) < size {
            if amounts.is_empty() {
                first = at as usize;
            }
            amounts.push(amount as f32);
        }
        at += 1.0;
    }
    amounts.iter_mut().for_each(|amount| *amount /= total as f32);
    (first, amounts)
}

/// Draws a sheet at another scale on a page of this size. `from` is the place on the
/// sheet where that page starts. Hidden colours of see-through pixels don't count.
pub fn resample(sheet: &Sheet, times: f64, from: [f64; 2], [wide, high]: [usize; 2]) -> Sheet {
    /// Rows of the result that are made together.
    const BAND: usize = 32;
    let shares = |count: usize, from: f64, size: usize| -> Vec<(usize, Vec<f32>)> {
        (0..count).into_par_iter().map(|i| share(from + (i as f64 + 0.5) / times, times, size)).collect()
    };
    let (across, down) = (shares(wide, from[0], sheet.width), shares(high, from[1], sheet.height));
    let mut result = sheet.part(wide, high);
    result.profile.clone_from(&sheet.profile);
    result.pixels.par_chunks_mut(wide * BAND).enumerate().for_each(|(band, pixels)| {
        let down = &down[band * BAND..][..pixels.len() / wide];
        let used = || down.iter().filter(|(_, amounts)| !amounts.is_empty());
        let Some(top) = used().map(|(first, _)| *first).min() else { return };
        let bottom = used().map(|(first, amounts)| first + amounts.len()).max().unwrap_or(top);
        // First every row by itself, with its colours multiplied by the opacity.
        let mut rows = vec![[0.0_f32; 5]; (bottom - top) * wide];
        for (y, row) in rows.chunks_mut(wide).enumerate() {
            let own = &sheet.pixels[(top + y) * sheet.width..][..sheet.width];
            for (sum, (first, amounts)) in row.iter_mut().zip(&across) {
                for (amount, pixel) in amounts.iter().zip(&own[*first..]) {
                    let part = amount * f32::from(pixel[4]) / 255.0;
                    (0..4).for_each(|i| sum[i] += part * f32::from(pixel[i]));
                    sum[4] += part;
                }
            }
        }
        for (row, (first, amounts)) in pixels.chunks_mut(wide).zip(down) {
            for (x, pixel) in row.iter_mut().enumerate() {
                let mut sum = [0.0_f32; 5];
                for (k, amount) in amounts.iter().enumerate() {
                    let from = rows[(first - top + k) * wide + x];
                    sum.iter_mut().zip(from).for_each(|(sum, v)| *sum += amount * v);
                }
                *pixel = settle(sum);
            }
        }
    });
    result
}

fn settle(sum: [f32; 5]) -> Pixel {
    let opacity = (sum[4].min(1.0) * 255.0 + 0.5) as u8;
    if opacity == 0 {
        return [0; 5];
    }
    let [c, m, y, k] = std::array::from_fn(|i| (sum[i] / sum[4] + 0.5).clamp(0.0, 255.0) as u8);
    [c, m, y, k, opacity]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A red block of 400 by 200 pixels with a blue edge, off the middle of an image.
    fn logo() -> Source {
        let mut sheet = Sheet::new(900, 700);
        for y in 100..300 {
            for x in 60..460 {
                let edge = x < 70 || y < 110 || x >= 450 || y >= 290;
                sheet.pixels[y * 900 + x] = if edge { [250, 200, 0, 0, 255] } else { [0, 250, 250, 0, 255] };
            }
        }
        let logo = find_logo(&sheet).unwrap();
        assert_eq!(logo, [60, 100, 460, 300]);
        Source {
            pdf: None,
            keep_rgb: false,
            marks: Vec::new(),
            preview: Arc::new(Preview::new(sheet)),
            logo,
            dpi: DPI,
            of_pictures: Some(DPI),
        }
    }

    fn cm(pixels: f32) -> f32 {
        pixels / DPI as f32 * 2.54
    }

    #[test]
    fn an_outline_fits_inside_the_chosen_size() {
        use crate::ring::{Ring, Width};
        let source = logo();
        // 2 cm wide, of which 10 % of the 1 cm tall side on each side is the outline.
        let size = Size { cm: 2.0, tall: false, bleed: 0.0 };
        for ring in [Ring { width: Width::Share(10.0), ..Ring::USUAL }, Ring { width: Width::Millimetres(1.0), colour: [0, 0, 0] }] {
            let choices = Choices { size, fix: Fix::nothing(0), trim: true, like: None, extra: 0, ring: Some(ring) };
            let (sheet, logo, _) = source.place_on_page(&choices).unwrap();
            let wide = logo[2] - logo[0];
            assert!((cm(wide as f32) - 2.0).abs() < 0.03, "{ring:?}: {} cm", cm(wide as f32));
            // The outline is round the logo, in its colour, and the logo is inside it.
            let middle = (logo[1] + logo[3]) / 2;
            let edge = sheet.pixels[middle * sheet.width + logo[0] + 4];
            let ink = if ring.colour == [0; 3] { [0, 0, 0, 255, 255] } else { [0, 0, 0, 0, 255] };
            assert_eq!(edge, ink);
            let inside = sheet.pixels[middle * sheet.width + (logo[0] + logo[2]) / 2];
            assert_eq!(inside, [0, 250, 250, 0, 255]);
        }
    }

    #[test]
    fn a_logo_gets_the_chosen_size_and_bleed() {
        let source = logo();
        let own = source.own_size(true, 1.0, true);
        assert!((own.cm - cm(200.0)).abs() < 0.001 && own.name() == "1.7 cm tall");

        // At its own size nothing changes. The bleed of 11.8 pixels needs 12.
        let made = make(&source, &Choices { size: own, fix: Fix::nothing(0), trim: true, like: None, extra: 0, ring: None }, &Extra::default()).unwrap();
        let sheet = made.after.sheet();
        assert_eq!((sheet.width, sheet.height, made.logo), (424, 224, [12, 12, 412, 212]));
        assert_eq!(sheet.pixels[100 * 424 + 200], [0, 250, 250, 0, 255]);
        assert_eq!(sheet.pixels[100 * 424 + 2], [250, 200, 0, 0, 255]);
        // The bleed reaches every side of the page, and the corners are round.
        assert!(sheet.pixels[100 * 424][4] > 0 && sheet.pixels[100 * 424 + 423][4] > 0);
        assert!(sheet.pixels[200][4] > 0 && sheet.pixels[223 * 424 + 200][4] > 0 && sheet.pixels[0][4] == 0);

        // Three times as large, by its width and with other bleed.
        for times in [3.0, 0.5] {
            let size = Size { tall: false, cm: cm(400.0 * times), bleed: 2.0 };
            let made = make(&source, &Choices { size, fix: Fix::nothing(0), trim: true, like: None, extra: 0, ring: None }, &Extra::default()).unwrap();
            let [left, top, right, bottom] = made.logo;
            // The soft edge of a larger one counts for a pixel on both sides.
            assert!((right - left).abs_diff((400.0 * times) as usize) <= 2, "{:?}", made.logo);
            assert!((bottom - top).abs_diff((200.0 * times) as usize) <= 2, "{:?}", made.logo);
            assert_eq!((left, top), (24, 24));
            let sheet = made.after.sheet();
            assert_eq!((sheet.width - right, sheet.height - bottom), (24, 24));
            assert_eq!(sheet.pixels[bottom / 2 * sheet.width + 3], [250, 200, 0, 0, 255]);
            assert!((source.sharpness(size).unwrap() - DPI / f64::from(times)).abs() < 0.5);
        }
    }

    #[test]
    fn the_edge_is_fixed_as_much_at_every_size() {
        // Colours that change across, so that any change at the edge shows.
        let mut source = logo();
        let mut sheet = source.preview.sheet().clone();
        for y in 100..300 {
            for x in 60..460 {
                sheet.pixels[y * 900 + x] = [(x % 200) as u8, (y % 200) as u8, 0, 0, 255];
            }
        }
        source.preview = Arc::new(Preview::new(sheet));
        let large = Size { tall: false, cm: cm(1200.0), bleed: 1.0 };
        let small = Size { tall: false, cm: cm(400.0), bleed: 1.0 };
        let fix = Fix { skip: 9, ..Fix::nothing(0) };
        assert_eq!(scaled(fix, 1.0 / 3.0).skip, 3);
        // How many pixels of the logo itself the fix changed.
        let changed = |like: Option<Size>| {
            let choices = Choices { size: small, fix, trim: true, like, extra: 0, ring: None };
            let own = Placed::new(&source, &choices).unwrap();
            let made = make(&source, &choices, &Extra::default()).unwrap();
            let after = made.after.sheet();
            own.sheet.pixels.iter().zip(&after.pixels).filter(|(was, now)| was[4] == 255 && was != now).count()
        };
        let (alone, like_large) = (changed(None), changed(Some(large)));
        // Around 1,200 pixels of edge, 9 deep alone and 3 deep like the large one.
        assert!(alone > 8000 && like_large < alone / 2, "{alone} {like_large}");
    }

    #[test]
    fn a_small_size_has_the_path_of_the_largest() {
        // A dot beside the logo, that is only large enough to trace at the large size.
        let mut source = logo();
        let mut sheet = source.preview.sheet().clone();
        for y in 200..204 {
            for x in 470..474 {
                sheet.pixels[y * 900 + x] = [0, 250, 250, 0, 255];
            }
        }
        source.logo = find_logo(&sheet).unwrap();
        source.preview = Arc::new(Preview::new(sheet));
        let large = Size { tall: false, cm: cm(1240.0), bleed: 1.0 };
        let small = Size { tall: false, cm: cm(100.0), bleed: 1.0 };
        let path = |size: Size, like: Option<Size>| {
            let choices = Choices { size, fix: Fix::nothing(0), trim: true, like, extra: 0, ring: None };
            make(&source, &choices, &Extra::default()).unwrap()
        };
        let (big, alone, like_large) = (path(large, None), path(small, None), path(small, Some(large)));
        assert!(alone.mask.len() < big.mask.len(), "{} {}", alone.mask.len(), big.mask.len());
        assert_eq!(like_large.mask.len(), big.mask.len());
        // In the same place as its own, at its own size.
        let bounds = |made: &Made| crate::vector::bounds(made.mask.iter()).unwrap();
        let [own, like] = [bounds(&alone), bounds(&like_large)];
        assert!(own.iter().zip(like).all(|(a, b)| a.abs_diff(b) <= 3), "{own:?} {like:?}");
    }

    #[test]
    fn a_lasso_changes_only_its_own_part() {
        let source = logo();
        let size = source.own_size(true, 1.0, true);
        let choices = Choices { size, fix: Fix::nothing(0), trim: true, like: None, extra: 0, ring: None };
        let solid = Solid { colour: Some([255, 255, 0]), choke: 2 };
        // The left half of the logo and the bleed around it.
        let lasso = Lasso { points: vec![[-0.2, -0.3], [0.5, -0.3], [0.5, 1.3], [-0.2, 1.3]], solid, logos: Vec::new() };
        assert!(source.edge_colour(&lasso.points).is_some());
        let plain = make(&source, &choices, &Extra::default()).unwrap();
        let all = make(&source, &Choices { fix: Fix { solid: Some(solid), ..Fix::nothing(0) }, ..choices }, &Extra::default()).unwrap();
        let extra = Extra { lassos: vec![lasso], ..Extra::default() };
        let some = make(&source, &Choices { extra: extra.key(), ..choices }, &extra).unwrap();
        let [plain, all, some] = [&plain, &all, &some].map(|made| made.after.sheet().clone());
        let at = |sheet: &Sheet, x: usize| sheet.pixels[112 * sheet.width + x];
        // Bleed and edge on the left are like those of an outline everywhere.
        for x in [4, 12, 13] {
            assert_eq!(at(&some, x), at(&all, x), "{x}");
            assert_ne!(at(&some, x), at(&plain, x), "{x}");
        }
        // On the right it stays as it was.
        for x in [some.width - 4, some.width - 13] {
            assert_eq!(at(&some, x), at(&plain, x), "{x}");
        }
        assert_ne!(extra.key(), 0);
    }

    /// Two squares side by side.
    fn two_parts() -> Source {
        let mut sheet = Sheet::new(900, 700);
        for y in 100..300 {
            for x in (60..200).chain(300..460) {
                let edge = x % 240 < 70 || y < 110 || y >= 290 || x % 300 >= 160;
                sheet.pixels[y * 900 + x] = if edge { [250, 200, 0, 0, 255] } else { [0, 250, 250, 0, 255] };
            }
        }
        let logo = find_logo(&sheet).unwrap();
        Source { pdf: None, keep_rgb: false, marks: Vec::new(), preview: Arc::new(Preview::new(sheet)), logo, dpi: DPI, of_pictures: Some(DPI) }
    }

    #[test]
    fn a_part_can_have_settings_of_its_own_at_every_size() {
        let source = two_parts();
        let large = source.own_size(true, 1.0, true);
        let small = Size { cm: large.cm / 2.0, ..large };
        let solid = Solid { colour: Some([255, 0, 255]), choke: 2 };
        for (size, like) in [(large, None), (small, Some(large))] {
            let choices = Choices { size, fix: Fix::nothing(0), trim: true, like, extra: 0, ring: None };
            let plain = make(&source, &choices, &Extra::default()).unwrap();
            // The part on the right on the largest size.
            let placed = Placed::new(&source, &Choices { size: large, like: None, ..choices }).unwrap();
            let right = (0..placed.logos.count()).max_by_key(|&logo| placed.logos.area(logo)[0]).unwrap();
            let extra = Extra { parts: vec![Fix { logo: right, solid: Some(solid), ..Fix::nothing(right) }], ..Extra::default() };
            let own = make(&source, &Choices { extra: extra.key(), ..choices }, &extra).unwrap();
            let [plain, own] = [&plain, &own].map(|made| made.after.sheet().clone());
            let [left, top, right, bottom] = Placed::new(&source, &choices).unwrap().logo;
            let y = (top + bottom) / 2;
            let at = |sheet: &Sheet, x: usize| sheet.pixels[y * sheet.width + x];
            // Just outside each square: the bleed.
            let (on_left, on_right) = (left - 2, right + 1);
            assert_eq!(at(&own, on_left), at(&plain, on_left), "{size:?}");
            assert_ne!(at(&own, on_right), at(&plain, on_right), "{size:?}");
        }
    }

    #[test]
    fn no_bleed_at_all_can_be_chosen() {
        let source = logo();
        let size = source.own_size(true, 0.0, true);
        let made = make(&source, &Choices { size, fix: Fix::nothing(0), trim: true, like: None, extra: 0, ring: None }, &Extra::default()).unwrap();
        let sheet = made.after.sheet();
        assert_eq!((sheet.width, sheet.height, made.logo), (400, 200, [0, 0, 400, 200]));
    }

    #[test]
    fn the_empty_space_can_stay() {
        let source = logo();
        let size = Size { bleed: 5.0, ..source.own_size(false, 0.0, false) };
        let (sheet, logo, _) = source.place_on_page(&Choices { size, fix: Fix::nothing(0), trim: false, like: None, extra: 0, ring: None }).unwrap();
        // It had 60 pixels on the left, and needs 60 and some more.
        let grow = (sheet.width - 900) / 2;
        assert!((1..8).contains(&grow) && sheet.height == 700 + 2 * grow);
        assert_eq!(logo, [60 + grow, 100 + grow, 460 + grow, 300 + grow]);
        // Otherwise the page stays as it was.
        let size = Size { bleed: 2.0, ..size };
        let (sheet, ..) = source.place_on_page(&Choices { size, fix: Fix::nothing(0), trim: false, like: None, extra: 0, ring: None }).unwrap();
        assert!(sheet.pixels == source.preview.sheet().pixels);
    }

    #[test]
    fn the_largest_size_fits_in_memory() {
        let source = logo();
        for trim in [true, false] {
            for tall in [true, false] {
                let (_, most) = source.sizes(tall, trim);
                let [wide, high] = source.both_sides(Size { tall, cm: most, bleed: 1.0 });
                let of_page = if trim { 1.0 } else { 900.0 * 700.0 / (400.0 * 200.0) };
                let count = f64::from(wide * high) / 2.54 / 2.54 * DPI * DPI * of_page;
                assert!((MOST * 0.98..MOST * 1.001).contains(&count), "{count}");
            }
        }
    }
}

