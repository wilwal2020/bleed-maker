//! What the sheet looks like on screen. Only used for the preview: the saved
//! file keeps the exact ink values.

use rayon::prelude::*;

use crate::{
    bleed::Patch,
    sheet::Sheet,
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
    screens([ink])[0]
}

/// The same for several at once, which is faster.
pub fn screens<const N: usize>(inks: [[u8; 4]; N]) -> [[f32; 3]; N] {
    let x: [[f32; N]; 4] = std::array::from_fn(|i| inks.map(|ink| f32::from(ink[i]) / 255.0));
    let mut out = FIT[0].map(|v| [v; N]);
    let (mut pairs, mut triples) = (5, 15);
    let mut add = |row: usize, amount: &[f32; N]| {
        for (out, f) in out.iter_mut().zip(FIT[row]) {
            out.iter_mut().zip(amount).for_each(|(o, amount)| *o += f * amount);
        }
    };
    let times = |a: &[f32; N], b: &[f32; N]| -> [f32; N] { std::array::from_fn(|i| a[i] * b[i]) };
    for i in 0..4 {
        add(1 + i, &x[i]);
        for j in i..4 {
            let pair = times(&x[i], &x[j]);
            add(pairs, &pair);
            pairs += 1;
            for k in j..4 {
                add(triples, &times(&pair, &x[k]));
                triples += 1;
            }
        }
    }
    std::array::from_fn(|n| out.map(|v| v[n].clamp(0.0, 255.0)))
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

impl Drop for Preview {
    fn drop(&mut self) {
        // A sheet of a few megapixels or more is worth handing back to Windows.
        if self.sheet.pixels.len() > 2_000_000 {
            crate::worker::let_go();
        }
    }
}

impl Preview {
    pub fn new(sheet: Sheet) -> Self {
        let mut smaller: Vec<(usize, Vec<[u8; 4]>)> = Vec::new();
        let (mut w, mut h) = (sheet.width / 2, sheet.height / 2);
        while w > 100 && h > 1 {
            let half = match smaller.last() {
                None => halve(w, h, sheet.width, &|from, row| sheet.visible_row(from, row)),
                Some((wide, pixels)) => halve(w, h, *wide, &copy(pixels)),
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
                None => halve_part(half, *w, area, wide, &|from, row| self.sheet.visible_row(from, row)),
                Some((wide, pixels)) => halve_part(half, *w, area, *wide, &copy(pixels)),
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
        let mut out = vec![0; size[0] * size[1] * 4];
        out.par_chunks_mut((size[0] * 4).max(1)).zip(top..top + size[1]).for_each(|(row, y)| {
            let from = y * wide + left;
            let row = row.as_chunks_mut().0;
            match level {
                0 => self.sheet.visible_row(from, row),
                n => row.copy_from_slice(&self.smaller[n - 1].1[from..from + size[0]]),
            }
        });
        out
    }
}

/// An image as it was opened, with smaller copies.
pub struct Photo {
    levels: Vec<(usize, Vec<[u8; 4]>)>,
}

impl Photo {
    /// The largest copy with at most this many pixels, or the smallest: its width and
    /// pixels, with their opacity last.
    pub fn smaller(&self, most: usize) -> (usize, &[[u8; 4]]) {
        let (wide, pixels) = self.levels.iter().find(|(_, pixels)| pixels.len() <= most).unwrap_or(&self.levels[self.levels.len() - 1]);
        (*wide, pixels)
    }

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
            let half = halve(w, h, *wide, &copy(last));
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

/// One row of a picture: where to start, and what to fill.
type Row<'a> = &'a (dyn Fn(usize, &mut [[u8; 4]]) + Sync);

fn copy(pixels: &[[u8; 4]]) -> impl Fn(usize, &mut [[u8; 4]]) + Sync {
    |from, row| row.copy_from_slice(&pixels[from..from + row.len()])
}

fn halve(w: usize, h: usize, wide: usize, row: Row) -> Vec<[u8; 4]> {
    let mut out = vec![[0; 4]; w * h];
    halve_part(&mut out, w, [0, 0, w, h], wide, row);
    out
}

/// Fills the part between left, top, right and bottom of a picture that is `w`
/// wide from one twice as large.
fn halve_part(out: &mut [[u8; 4]], w: usize, [left, top, right, bottom]: [usize; 4], wide: usize, row: Row) {
    let count = right.saturating_sub(left);
    let rows = out.par_chunks_mut(w).enumerate().skip(top).take(bottom.saturating_sub(top));
    rows.for_each_init(
        || vec![[0; 4]; count * 4],
        |two, (y, out)| {
            let (first, second) = two.split_at_mut(count * 2);
            row(y * 2 * wide + left * 2, first);
            row((y * 2 + 1) * wide + left * 2, second);
            let four = first.as_chunks::<2>().0.iter().zip(second.as_chunks::<2>().0);
            for (out, (a, b)) in out[left..right].iter_mut().zip(four) {
                *out = std::array::from_fn(|i| {
                    let sum = u16::from(a[0][i]) + u16::from(a[1][i]) + u16::from(b[0][i]) + u16::from(b[1][i]);
                    ((sum + 2) / 4) as u8
                });
            }
        },
    );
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
            let patch = Patch { left, top, width: 121, pixels, rgb: false };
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
