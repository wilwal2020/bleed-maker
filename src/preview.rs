//! What the sheet looks like on screen. Only used for the preview: the saved
//! file keeps the exact ink values.

use rayon::prelude::*;

use crate::{
    bleed::Patch,
    sheet::{Pixel, Sheet},
};

/// Screen colour from ink, as a formula fitted to the FOGRA39 print profile.
/// One row per combination of C, M, Y and K.
const FIT: [[f32; 3]; 35] = [
    [255.0, 255.1, 255.6],
    [-161.7, -86.9, -17.8],
    [-26.8, -160.3, -93.4],
    [2.8, -17.9, -162.3],
    [-182.9, -183.9, -182.9],
    [-285.6, -23.1, -5.3],
    [99.7, 64.3, 8.1],
    [54.6, 7.4, 16.7],
    [158.5, 73.7, 7.3],
    [10.3, -47.7, -64.7],
    [-1.0, 8.1, 90.4],
    [6.8, 129.3, 82.1],
    [2.1, -5.5, -71.9],
    [-11.8, 9.2, 135.7],
    [-11.9, -7.1, -9.3],
    [149.0, 12.1, -6.4],
    [4.6, -3.9, 10.9],
    [-36.4, 3.8, -3.4],
    [81.1, 4.1, 12.6],
    [23.2, 60.1, 15.8],
    [-10.0, -4.2, -52.3],
    [-99.2, -100.2, -2.5],
    [-1.6, -1.3, 80.5],
    [-14.1, -0.3, -59.7],
    [18.4, 7.2, 7.4],
    [-12.6, -35.1, 25.5],
    [-11.2, 23.4, 6.2],
    [5.8, 47.8, 12.5],
    [0.7, -5.6, 57.4],
    [8.2, -13.3, -113.1],
    [20.1, 13.5, 10.5],
    [-3.0, 4.8, -31.4],
    [3.1, 1.4, 51.6],
    [0.8, 8.0, 22.0],
    [-29.4, -34.5, -35.3],
];

pub fn screen(ink: [u8; 4]) -> [f32; 3] {
    let x = ink.map(|v| f32::from(v) / 255.0);
    let mut out = FIT[0];
    let (mut pairs, mut triples) = (5, 15);
    let mut add = |row: usize, amount: f32| {
        for (o, f) in out.iter_mut().zip(FIT[row]) {
            *o += f * amount;
        }
    };
    for i in 0..4 {
        add(1 + i, x[i]);
        for j in i..4 {
            add(pairs, x[i] * x[j]);
            pairs += 1;
            for k in j..4 {
                add(triples, x[i] * x[j] * x[k]);
                triples += 1;
            }
        }
    }
    out.map(|v| v.clamp(0.0, 255.0))
}

/// Red, green and blue already multiplied by the opacity, and the opacity.
pub fn visible([c, m, y, k, opacity]: Pixel) -> [u8; 4] {
    if opacity == 0 {
        return [0; 4];
    }
    let part = f32::from(opacity) / 255.0;
    let [r, g, b] = screen([c, m, y, k]).map(|v| (v * part + 0.5) as u8);
    [r, g, b, opacity]
}

/// Something that can be shown on screen at any zoom level.
pub trait Look: Sync {
    /// Width and height on the sheet.
    fn size(&self) -> (usize, usize);
    /// How many times it can be halved.
    fn levels(&self) -> usize;
    /// Width and height after halving it `level` times.
    fn level_size(&self, level: usize) -> [usize; 2];
    /// Part of it, starting here and of this size.
    fn part(&self, level: usize, from: [usize; 2], size: [usize; 2]) -> Vec<u8>;
    /// Whether it can be drawn at any size with `exact`.
    fn any_size(&self) -> bool {
        false
    }
    /// Part of it at exactly this many pixels per sheet pixel.
    fn exact(&self, _zoom: f32, _from: [usize; 2], _size: [usize; 2]) -> Vec<u8> {
        unreachable!("only for what can be drawn at any size")
    }
    /// How many of the levels are larger than the sheet.
    fn larger(&self) -> usize {
        0
    }
}

/// A sheet with smaller copies, so any zoom level can be drawn quickly.
#[derive(Clone)]
pub struct Preview {
    sheet: Sheet,
    /// Each one half the size of the one before, starting at half the sheet.
    smaller: Vec<(usize, Vec<[u8; 4]>)>,
}

impl Preview {
    pub fn new(sheet: Sheet) -> Self {
        let mut smaller: Vec<(usize, Vec<[u8; 4]>)> = Vec::new();
        let (mut w, mut h) = (sheet.width / 2, sheet.height / 2);
        while w > 100 && h > 1 {
            let half = match smaller.last() {
                None => halve(w, h, sheet.width, |at| visible(sheet.pixels[at])),
                Some((wide, pixels)) => halve(w, h, *wide, |at| pixels[at]),
            };
            smaller.push((w, half));
            (w, h) = (w / 2, h / 2);
        }
        Self { sheet, smaller }
    }

    pub fn sheet(&self) -> &Sheet {
        &self.sheet
    }

    /// Changes a part of the sheet, and the same part of the smaller copies.
    pub fn change(&mut self, patch: &Patch) {
        let wide = self.sheet.width;
        let rows = self.sheet.pixels.par_chunks_mut(wide).skip(patch.top);
        rows.zip(patch.pixels.par_chunks(patch.width)).for_each(|(row, new)| {
            for (pixel, new) in row[patch.left..].iter_mut().zip(new) {
                if let Some(new) = new {
                    *pixel = *new;
                }
            }
        });
        let (mut left, mut top) = (patch.left, patch.top);
        let (mut right, mut bottom) = (left + patch.width, top + patch.pixels.len() / patch.width);
        for level in 0..self.smaller.len() {
            let (larger, rest) = self.smaller.split_at_mut(level);
            let (w, half) = &mut rest[0];
            (left, top) = (left / 2, top / 2);
            (right, bottom) = (right.div_ceil(2).min(*w), bottom.div_ceil(2).min(half.len() / *w));
            let area = [left, top, right, bottom];
            match larger.last() {
                None => halve_part(half, *w, area, wide, |at| visible(self.sheet.pixels[at])),
                Some((wide, pixels)) => halve_part(half, *w, area, *wide, |at| pixels[at]),
            }
        }
    }
}

impl Look for Preview {
    fn size(&self) -> (usize, usize) {
        (self.sheet.width, self.sheet.height)
    }

    fn levels(&self) -> usize {
        self.smaller.len()
    }

    fn level_size(&self, level: usize) -> [usize; 2] {
        match level {
            0 => [self.sheet.width, self.sheet.height],
            n => [self.smaller[n - 1].0, self.smaller[n - 1].1.len() / self.smaller[n - 1].0],
        }
    }

    fn part(&self, level: usize, [left, top]: [usize; 2], size: [usize; 2]) -> Vec<u8> {
        let [wide, _] = self.level_size(level);
        let mut out = Vec::with_capacity(size[0] * size[1] * 4);
        for y in top..top + size[1] {
            let line = y * wide + left..y * wide + left + size[0];
            match level {
                0 => out.extend(self.sheet.pixels[line].iter().flat_map(|&pixel| visible(pixel))),
                n => out.extend_from_slice(self.smaller[n - 1].1[line].as_flattened()),
            }
        }
        out
    }
}

/// An image as it was opened, with smaller copies.
pub struct Photo {
    levels: Vec<(usize, Vec<[u8; 4]>)>,
}

impl Photo {
    pub fn new(width: usize, pixels: &[[u8; 4]]) -> Self {
        let shade = |&[r, g, b, opacity]: &[u8; 4]| {
            let part = |v: u8| ((u16::from(v) * u16::from(opacity) + 127) / 255) as u8;
            [part(r), part(g), part(b), opacity]
        };
        let mut levels = vec![(width, pixels.par_iter().map(shade).collect::<Vec<_>>())];
        loop {
            let (wide, last) = &levels[levels.len() - 1];
            let (w, h) = (wide / 2, last.len() / wide / 2);
            if w <= 100 || h <= 1 {
                return Self { levels };
            }
            let half = halve(w, h, *wide, |at| last[at]);
            levels.push((w, half));
        }
    }
}

impl Look for Photo {
    fn size(&self) -> (usize, usize) {
        self.level_size(0).into()
    }

    fn levels(&self) -> usize {
        self.levels.len() - 1
    }

    fn level_size(&self, level: usize) -> [usize; 2] {
        let (wide, pixels) = &self.levels[level];
        [*wide, pixels.len() / wide]
    }

    fn part(&self, level: usize, [left, top]: [usize; 2], size: [usize; 2]) -> Vec<u8> {
        let (wide, pixels) = &self.levels[level];
        let lines = (top..top + size[1]).flat_map(|y| pixels[y * wide + left..][..size[0]].as_flattened());
        lines.copied().collect()
    }
}

fn halve(w: usize, h: usize, wide: usize, pixel: impl Fn(usize) -> [u8; 4] + Sync) -> Vec<[u8; 4]> {
    let mut out = vec![[0; 4]; w * h];
    halve_part(&mut out, w, [0, 0, w, h], wide, pixel);
    out
}

/// Fills the part between left, top, right and bottom of a picture that is `w`
/// wide from one twice as large.
fn halve_part(
    out: &mut [[u8; 4]],
    w: usize,
    [left, top, right, bottom]: [usize; 4],
    wide: usize,
    pixel: impl Fn(usize) -> [u8; 4] + Sync,
) {
    let rows = out.par_chunks_mut(w).enumerate().skip(top).take(bottom.saturating_sub(top));
    rows.for_each(|(y, row)| {
        for (x, out) in row.iter_mut().enumerate().take(right).skip(left) {
            let at = y * 2 * wide + x * 2;
            let four = [at, at + 1, at + wide, at + wide + 1].map(&pixel);
            *out = std::array::from_fn(|i| {
                ((four.iter().map(|p| u16::from(p[i])).sum::<u16>() + 2) / 4) as u8
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_part_looks_the_same_as_a_new_preview() {
        let mut sheet = Sheet::new(1003, 701);
        sheet.pixels.iter_mut().enumerate().for_each(|(i, p)| *p = [(i % 251) as u8, 0, (i % 83) as u8, 0, 255]);
        let mut preview = Preview::new(sheet.clone());
        for (left, top) in [(0, 0), (333, 201), (1003 - 121, 701 - 90)] {
            let pixels = (0..121 * 90).map(|i| (i % 3 > 0).then_some([0, 200, (i % 97) as u8, 9, 255])).collect();
            let patch = Patch { left, top, width: 121, pixels };
            preview.change(&patch);
            for (i, pixel) in patch.pixels.iter().enumerate().filter_map(|(i, p)| Some((i, (*p)?))) {
                sheet.pixels[(top + i / 121) * 1003 + left + i % 121] = pixel;
            }
            let fresh = Preview::new(sheet.clone());
            assert!(preview.sheet.pixels == sheet.pixels);
            assert!(preview.smaller == fresh.smaller);
        }
    }
}
