//! An outline around the whole logo, in a colour of its own, given in Touch-up. It is part
//! of the artwork from then on, so it gets the bleed and the mask path around it. As a share
//! of the shorter side of the logo it looks the same at every size, as millimetres it stays
//! as wide.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use eframe::egui;
use rayon::prelude::*;

use crate::sheet::{Pixel, Sheet};

/// How wide the outline is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Width {
    /// Percent of the shorter side of the logo.
    Share(f32),
    Millimetres(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ring {
    pub width: Width,
    /// Red, green and blue.
    pub colour: [u8; 3],
}

impl Ring {
    /// 2 percent of the shorter side, in white.
    pub const USUAL_SHARE: f32 = 2.0;
    pub const USUAL: Self = Self { width: Width::Share(Self::USUAL_SHARE), colour: [255; 3] };
    /// The most it can be, either way.
    pub const MOST_SHARE: f32 = 25.0;
    pub const MOST_MM: f32 = 50.0;

    /// How many pixels wide it is around a logo with this box, at this many pixels per inch.
    pub fn pixels(&self, logo: [usize; 4], dpi: f64) -> f32 {
        match self.width {
            Width::Share(share) => {
                let shorter = (logo[2] - logo[0]).min(logo[3] - logo[1]) as f32;
                shorter * share / 100.0
            }
            Width::Millimetres(mm) => (f64::from(mm) / 25.4 * dpi) as f32,
        }
    }

    /// How wide it is in millimetres around a logo whose shorter side is this many centimetres.
    pub fn millimetres(&self, shorter_cm: f32) -> f32 {
        match self.width {
            Width::Share(share) => shorter_cm * 10.0 * share / 100.0,
            Width::Millimetres(mm) => mm,
        }
    }

    /// Its colour as a pixel of this kind of sheet.
    fn ink(&self, rgb: bool) -> Pixel {
        let [r, g, b] = self.colour.map(f32::from);
        if rgb {
            return [255 - self.colour[0], 255 - self.colour[1], 255 - self.colour[2], 0, 255];
        }
        // The plain way, with as much black as can be.
        let k = 255.0 - r.max(g).max(b);
        let rest = |v: f32| if k >= 255.0 { 0.0 } else { (255.0 - v - k) / (255.0 - k) * 255.0 };
        let ink = |v: f32| v.round().clamp(0.0, 255.0) as u8;
        [ink(rest(r)), ink(rest(g)), ink(rest(b)), ink(k), 255]
    }
}

/// The outline each file has, by the file's path.
static RINGS: Mutex<BTreeMap<PathBuf, Ring>> = Mutex::new(BTreeMap::new());

pub fn of(file: &Path) -> Option<Ring> {
    RINGS.lock().unwrap_or_else(|broken| broken.into_inner()).get(file).copied()
}

/// Gives a file an outline, or takes it away.
pub fn set(file: &Path, ring: Option<Ring>) {
    let mut all = RINGS.lock().unwrap_or_else(|broken| broken.into_inner());
    match ring {
        Some(ring) => all.insert(file.to_owned(), ring),
        None => all.remove(file),
    };
}

/// How far each pixel is from the nearest one of the artwork, squared. Further than the
/// sheet is wide and high where there is none.
fn distances(inside: &[bool], wide: usize, high: usize) -> Vec<f32> {
    // Larger than any real distance, and small enough to stay exact.
    let far = 2.0 * ((wide + high) as f64).powi(2);
    // Along each row, then along each column of that: the exact distance, in two steps.
    let mut rows: Vec<f64> = vec![far; wide * high];
    rows.par_chunks_mut(wide).enumerate().for_each(|(y, row)| {
        let line: Vec<f64> = (0..wide).map(|x| if inside[y * wide + x] { 0.0 } else { far }).collect();
        row.copy_from_slice(&lower_envelope(&line));
    });
    let columns: Vec<Vec<f64>> = (0..wide)
        .into_par_iter()
        .map(|x| {
            let line: Vec<f64> = (0..high).map(|y| rows[y * wide + x]).collect();
            lower_envelope(&line)
        })
        .collect();
    let mut all = vec![0.0; wide * high];
    all.par_chunks_mut(wide).enumerate().for_each(|(y, row)| {
        for (x, d) in row.iter_mut().enumerate() {
            *d = columns[x][y] as f32;
        }
    });
    all
}

/// The smallest of `given[q] + (p - q)²` for every place p, by Felzenszwalb and Huttenlocher.
fn lower_envelope(given: &[f64]) -> Vec<f64> {
    let n = given.len();
    if n == 0 {
        return Vec::new();
    }
    let (mut hull, mut starts) = (vec![0usize; n], vec![0.0f64; n + 1]);
    let mut k = 0;
    (starts[0], starts[1]) = (f64::NEG_INFINITY, f64::INFINITY);
    let meet = |a: usize, b: usize| ((given[b] + (b * b) as f64) - (given[a] + (a * a) as f64)) / (2.0 * (b as f64 - a as f64));
    for q in 1..n {
        let mut s = meet(hull[k], q);
        // The first start is minus infinity, so this stops there.
        while s <= starts[k] {
            k -= 1;
            s = meet(hull[k], q);
        }
        k += 1;
        hull[k] = q;
        (starts[k], starts[k + 1]) = (s, f64::INFINITY);
    }
    k = 0;
    (0..n)
        .map(|p| {
            while starts[k + 1] < p as f64 {
                k += 1;
            }
            let q = hull[k];
            (p as f64 - q as f64).powi(2) + given[q]
        })
        .collect()
}

/// How much of each pixel the outline covers, from 0 to 1, for an outline this many pixels
/// wide around what is opaque enough.
pub fn coverage(sheet: &Sheet, width: f32) -> Vec<f32> {
    let inside: Vec<bool> = sheet.pixels.par_iter().map(|pixel| pixel[4] >= 128).collect();
    cover(&inside, sheet.width, sheet.height, width)
}

fn cover(inside: &[bool], wide: usize, high: usize, width: f32) -> Vec<f32> {
    let far = distances(inside, wide, high);
    // Smooth at its edge, like the rest of the artwork.
    far.par_iter().map(|d| (width + 0.5 - d.sqrt()).clamp(0.0, 1.0)).collect()
}

/// The outline by itself, to show under a picture of `pixels` (opacity last), which is
/// `times` smaller than the picture is at 300 pixels per inch. Gives where it goes, in
/// pixels of the smaller picture, as it reaches past its edges.
pub fn alone(wide: usize, pixels: &[[u8; 4]], ring: &Ring, times: f32) -> Option<(egui::ColorImage, [f32; 4])> {
    let high = pixels.len() / wide.max(1);
    let opaque = |pixel: &[u8; 4]| pixel[3] >= 128;
    let (mut left, mut top, mut right, mut bottom) = (usize::MAX, usize::MAX, 0, 0);
    for (at, _) in pixels.iter().enumerate().filter(|(_, pixel)| opaque(pixel)) {
        let (x, y) = (at % wide, at / wide);
        (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x + 1), bottom.max(y + 1));
    }
    if right <= left || bottom <= top {
        return None;
    }
    let width = ring.pixels([left, top, right, bottom], f64::from(crate::sheet::DPI as f32 / times));
    let room = width.ceil() as usize + 2;
    let (w, h) = (wide + 2 * room, high + 2 * room);
    let mut inside = vec![false; w * h];
    for (at, pixel) in pixels.iter().enumerate() {
        inside[(at / wide + room) * w + at % wide + room] = opaque(pixel);
    }
    let covered = cover(&inside, w, h, width);
    let [r, g, b] = ring.colour;
    let colours = covered.par_iter().map(|c| egui::Color32::from_rgba_unmultiplied(r, g, b, (c * 255.0).round() as u8)).collect();
    let image = egui::ColorImage { size: [w, h], pixels: colours, source_size: egui::vec2(w as f32, h as f32) };
    let room = room as f32;
    Some((image, [-room, -room, wide as f32 + room, high as f32 + room]))
}

/// The outline of a file: whether it has one, how wide and in what colour. Gives true when
/// it changed.
pub fn controls(ui: &mut egui::Ui, file: &Path) -> bool {
    use crate::look::{choice, tick};
    let before = of(file);
    // What it was the last time it was on, to turn it on again like that.
    let last_id = egui::Id::unique("the last outline");
    let last = ui.data(|d| d.get_temp::<Ring>(last_id)).unwrap_or(Ring::USUAL);
    let mut on = before.is_some();
    let about = "An outline around the whole logo. It is part of the artwork in Add bleed, with the bleed and the mask path around it";
    tick(ui, &mut on, "Outline").on_hover_text(about);
    let Some(mut ring) = on.then(|| before.unwrap_or(last)) else {
        if before.is_some() {
            set(file, None);
        }
        return before.is_some();
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let share = matches!(ring.width, Width::Share(_));
        let about = "A share of the logo's shorter side, so it grows with each size in Add bleed";
        if choice(ui, "% of logo", share).on_hover_text(about).clicked() && !share {
            ring.width = Width::Share(Ring::USUAL_SHARE);
        }
        if choice(ui, "mm", !share).on_hover_text("As wide at every size").clicked() && share {
            ring.width = Width::Millimetres(2.0);
        }
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label("Width");
        match &mut ring.width {
            Width::Share(share) => ui.add(egui::DragValue::new(share).range(0.1..=Ring::MOST_SHARE).speed(0.05).max_decimals(1).suffix(" %")),
            Width::Millimetres(mm) => ui.add(egui::DragValue::new(mm).range(0.1..=Ring::MOST_MM).speed(0.05).max_decimals(1).suffix(" mm")),
        };
        ui.label("Colour");
        ui.color_edit_button_srgb(&mut ring.colour);
    });
    let note = match ring.width {
        Width::Share(_) => format!("{:.1} mm at 10 cm. The sizes in Add bleed include the outline.", ring.millimetres(10.0)),
        Width::Millimetres(_) => "The sizes in Add bleed include the outline.".to_owned(),
    };
    ui.add(egui::Label::new(egui::RichText::new(note).small().weak()).wrap());
    ui.data_mut(|d| d.insert_temp(last_id, ring));
    if before != Some(ring) {
        set(file, Some(ring));
        return true;
    }
    false
}

/// Gives the outline of one file to another made of it.
pub fn pass_on(from: &Path, to: &Path) {
    if let Some(ring) = of(from) {
        set(to, Some(ring));
    }
}

/// Puts the outline under the artwork, `width` pixels wide around it. The sheet needs room
/// for it.
pub fn paint(sheet: &mut Sheet, ring: &Ring, width: f32) {
    if width <= 0.0 {
        return;
    }
    let ink = ring.ink(sheet.rgb);
    let covered = coverage(sheet, width);
    sheet.pixels.par_iter_mut().zip(covered).for_each(|(pixel, cover)| {
        if cover <= 0.0 {
            return;
        }
        // The artwork over the outline.
        let (a, r) = (f32::from(pixel[4]) / 255.0, cover);
        let alpha = a + r * (1.0 - a);
        if alpha <= 0.0 {
            return;
        }
        let mut out = [0u8; 5];
        for i in 0..4 {
            let mixed = (f32::from(pixel[i]) * a + f32::from(ink[i]) * r * (1.0 - a)) / alpha;
            out[i] = mixed.round().clamp(0.0, 255.0) as u8;
        }
        out[4] = (alpha * 255.0).round() as u8;
        *pixel = out;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outline_goes_around_at_its_width() {
        let mut sheet = Sheet::new(100, 60);
        for y in 20..40 {
            for x in 20..80 {
                sheet.pixels[y * 100 + x] = [0, 255, 255, 0, 255];
            }
        }
        // 20 pixels is the shorter side, so 25 % is 5 pixels.
        let ring = Ring { width: Width::Share(25.0), ..Ring::USUAL };
        let width = ring.pixels([20, 20, 80, 40], 300.0);
        assert_eq!(width, 5.0);
        paint(&mut sheet, &ring, width);
        let at = |x: usize, y: usize| sheet.pixels[y * 100 + x];
        // The logo stays, white is around it as far as it reaches, and nothing further out.
        assert_eq!(at(50, 30), [0, 255, 255, 0, 255]);
        assert_eq!(at(16, 30), [0, 0, 0, 0, 255]);
        assert_eq!(at(50, 43), [0, 0, 0, 0, 255]);
        // The last one, 5 away, is half covered, as an edge between pixels.
        assert_eq!(at(50, 44), [0, 0, 0, 0, 128]);
        assert_eq!(at(50, 46)[4], 0);
        assert_eq!(at(10, 30)[4], 0);
        // Round at the corners: the corner itself is further than 5 away.
        assert_eq!(at(15, 15)[4], 0);
        assert!(at(17, 17)[4] > 200);
        // As millimetres, the same at any logo.
        let mm = Ring { width: Width::Millimetres(2.54), ..Ring::USUAL };
        assert!((mm.pixels([0, 0, 10, 10], 300.0) - 30.0).abs() < 0.01);
        assert!((Ring::USUAL.millimetres(10.0) - 2.0).abs() < 1e-5);
        assert_eq!(Ring { colour: [255, 0, 0], ..Ring::USUAL }.ink(false), [0, 255, 255, 0, 255]);
        assert_eq!(Ring { colour: [0, 0, 0], ..Ring::USUAL }.ink(false), [0, 0, 0, 255, 255]);
    }

    #[test]
    fn distances_are_exact() {
        let inside = [false, false, true, false, false, false];
        let far = distances(&inside, 6, 1);
        assert_eq!(far, [4.0, 1.0, 0.0, 1.0, 4.0, 9.0]);
        let mut inside = vec![false; 25];
        inside[12] = true;
        let far = distances(&inside, 5, 5);
        assert_eq!(far[0], 8.0);
        assert_eq!(far[7], 1.0);
        assert_eq!(far[24], 8.0);
    }
}
