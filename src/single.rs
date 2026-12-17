//! One logo, made at any size on paper, with bleed that goes with that size.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use rayon::prelude::*;

use crate::{
    auto::auto_fix,
    bleed::{Fix, add_bleed, find_bad, find_shape, outline_colour},
    image_file,
    logos::Logos,
    preview::Preview,
    read::draw_sheet,
    settings::{MOST_SIZES, NewLogos},
    sheet::{DPI, Pixel, Sheet},
    trace::trace,
    worker::{Mask, is_ours, pixels},
};

/// The most bleed a logo can get, in millimetres. More than on a sheet, as a logo can
/// be large.
pub const WIDEST: f32 = 10.0;
/// The smallest and the largest logo, in centimetres.
pub const SMALLEST: f32 = 0.5;
pub const LARGEST: f32 = 200.0;
/// Most pixels that the result can have.
const MOST: f64 = 80_000_000.0;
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
        let sheet = Sheet { marks: Vec::new(), under_marks: Vec::new(), left_out_marks: Vec::new(), ..sheet };
        Ok(Self { pdf, keep_rgb, marks, preview: Arc::new(Preview::new(sheet)), logo, dpi, of_pictures })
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

    /// The logo at the chosen size, on a page with room for its bleed, and where it is
    /// on that.
    pub fn place(&self, choices: &Choices) -> Result<(Sheet, [usize; 4]), String> {
        let mut times = choices.size.pixels() / self.logo_size()[usize::from(choices.size.tall)];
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
        }
        if (times - 1.0).abs() < SAME {
            times = 1.0;
            logo = logo.map(f64::round);
        }
        let bleed = pixels(choices.size.bleed).ceil();
        // A little more, as edges can end up a pixel further out.
        let need = f64::from(bleed) + 4.0;
        let [left, top, right, bottom] = logo.map(|v| v * times);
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
        let placed = resample(sheet, times, from.map(|v| v / times), size.map(|v| v as usize));
        let logo = find_logo(&placed).ok_or("The logo is too thin for this size")?;
        if !choices.trim {
            return Ok((placed, logo));
        }
        let bleed = bleed as usize;
        let [left, top] = [logo[0], logo[1]].map(|v| v.saturating_sub(bleed));
        let area = [left, top, (logo[2] + bleed).min(placed.width), (logo[3] + bleed).min(placed.height)];
        Ok((cut(&placed, area), [logo[0] - left, logo[1] - top, logo[2] - left, logo[3] - top]))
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
}

/// A logo at one of its sizes, before it gets bleed.
pub struct Placed {
    size: Size,
    trim: bool,
    sheet: Sheet,
    logo: [usize; 4],
    mask: Mask,
    logos: Logos,
}

impl Placed {
    pub fn new(source: &Source, choices: &Choices) -> Result<Self, String> {
        let (sheet, logo) = source.place(choices)?;
        let (mask, logos) = rayon::join(|| Arc::new(trace(&sheet)), || Logos::find(&sheet));
        Ok(Self { size: choices.size, trim: choices.trim, sheet, logo, mask, logos })
    }

    /// Whether it is the one for these choices. What is done at the edge makes no
    /// difference.
    pub fn fits(&self, choices: &Choices) -> bool {
        (self.size, self.trim) == (choices.size, choices.trim)
    }

    pub fn pixels(&self) -> usize {
        self.sheet.pixels.len()
    }

    pub fn make(&self, choices: &Choices) -> Made {
        let mut sheet = self.sheet.clone();
        let fix = |logo| Fix { logo, ..choices.fix };
        let fixes: Vec<Fix> = match choices.fix == Fix::nothing(choices.fix.logo) {
            true => Vec::new(),
            false => (0..self.logos.count()).map(fix).collect(),
        };
        add_bleed(&mut sheet, pixels(choices.size.bleed), &self.logos, &fixes);
        Made { choices: *choices, after: Arc::new(Preview::new(sheet)), mask: self.mask.clone(), logo: self.logo }
    }

    /// Made with the bleed of a larger size of the same logo, made smaller, so that both
    /// look the same. The logo itself and how far its bleed reaches stay its own.
    pub fn make_like(&self, large: &Placed, choices: &Choices) -> Made {
        let mut made = self.make(choices);
        let [sl, st, sr, sb] = self.logo.map(|v| v as f64);
        let [ll, lt, lr, lb] = large.logo.map(|v| v as f64);
        if sr - sl < 2.0 || sb - st < 2.0 || lr - ll < 2.0 {
            return made;
        }
        let (rx, ry) = ((lr - ll) / (sr - sl), (lb - lt) / (sb - st));
        // As wide as this one's, in the pixels of the large one.
        let fix = |logo| Fix { logo, ..choices.fix };
        let fixes: Vec<Fix> = match choices.fix == Fix::nothing(choices.fix.logo) {
            true => Vec::new(),
            false => (0..large.logos.count()).map(fix).collect(),
        };
        let mut wide = large.sheet.clone();
        add_bleed(&mut wide, pixels(choices.size.bleed) * rx as f32, &large.logos, &fixes);
        let mut sheet = made.after.sheet().clone();
        let (w, lw, lh) = (sheet.width, wide.width, wide.height);
        let own = &self.sheet.pixels;
        sheet.pixels.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, pixel) in row.iter_mut().enumerate() {
                // Only the bleed, where there was nothing.
                if pixel[4] == 0 || own[y * w + x][4] > 0 {
                    continue;
                }
                let bx = ll + (x as f64 + 0.5 - sl) * rx;
                let by = lt + (y as f64 + 0.5 - st) * ry;
                if bx < 0.0 || by < 0.0 || bx >= lw as f64 || by >= lh as f64 {
                    continue;
                }
                // The nearest one, so that the colours stay real colours.
                let there = wide.pixels[by as usize * lw + bx as usize];
                if there[4] > 0 {
                    pixel[..4].copy_from_slice(&there[..4]);
                }
            }
        });
        made.after = Arc::new(Preview::new(sheet));
        made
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

    /// The settings that take the streaks out of its bleed, if it has any.
    pub fn auto_fix(&self) -> Option<Fix> {
        let fix = auto_fix(&self.sheet, [0, 0], pixels(self.size.bleed), &self.logos, self.main_part())?;
        Some(Fix { logo: 0, ..fix })
    }

    /// The colour that most of its edge has.
    pub fn outline(&self) -> [u8; 3] {
        outline_colour(&self.sheet, [0, 0], &self.logos, self.main_part())
    }
}

pub fn make(source: &Source, choices: &Choices) -> Result<Made, String> {
    let own = Placed::new(source, choices)?;
    match choices.of_largest() {
        Some(largest) => Ok(own.make_like(&Placed::new(source, &largest)?, choices)),
        None => Ok(own.make(choices)),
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
    fn a_logo_gets_the_chosen_size_and_bleed() {
        let source = logo();
        let own = source.own_size(true, 1.0, true);
        assert!((own.cm - cm(200.0)).abs() < 0.001 && own.name() == "1.7 cm tall");

        // At its own size nothing changes. The bleed of 11.8 pixels needs 12.
        let made = make(&source, &Choices { size: own, fix: Fix::nothing(0), trim: true, like: None }).unwrap();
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
            let made = make(&source, &Choices { size, fix: Fix::nothing(0), trim: true, like: None }).unwrap();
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
    fn no_bleed_at_all_can_be_chosen() {
        let source = logo();
        let size = source.own_size(true, 0.0, true);
        let made = make(&source, &Choices { size, fix: Fix::nothing(0), trim: true, like: None }).unwrap();
        let sheet = made.after.sheet();
        assert_eq!((sheet.width, sheet.height, made.logo), (400, 200, [0, 0, 400, 200]));
    }

    #[test]
    fn the_empty_space_can_stay() {
        let source = logo();
        let size = Size { bleed: 5.0, ..source.own_size(false, 0.0, false) };
        let (sheet, logo) = source.place(&Choices { size, fix: Fix::nothing(0), trim: false, like: None }).unwrap();
        // It had 60 pixels on the left, and needs 60 and some more.
        let grow = (sheet.width - 900) / 2;
        assert!((1..8).contains(&grow) && sheet.height == 700 + 2 * grow);
        assert_eq!(logo, [60 + grow, 100 + grow, 460 + grow, 300 + grow]);
        // Otherwise the page stays as it was.
        let size = Size { bleed: 2.0, ..size };
        let (sheet, _) = source.place(&Choices { size, fix: Fix::nothing(0), trim: false, like: None }).unwrap();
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
