//! The whole print sheet as pixels.

use rayon::prelude::*;

use crate::preview::{screen, screens};

/// Every sheet is worked on at this resolution, the same as Photoshop saves.
pub const DPI: f64 = 300.0;

/// Cyan, magenta, yellow, black and opacity. The inks are not scaled by the
/// opacity, so a half see-through pink pixel still holds the full pink.
/// On an RGB sheet the first three are how much red, green and blue is missing,
/// and the black isn't used. So no ink is white there too, and mixing is the same.
pub type Pixel = [u8; 5];

#[derive(Clone)]
pub struct Sheet {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Pixel>,
    /// Registration marks, kept apart because they must not get any bleed.
    pub marks: Vec<(usize, Pixel)>,
    /// What was under each mark, while the marks are painted on.
    pub under_marks: Vec<Pixel>,
    /// Whether its colours are red, green and blue, and stay that way.
    pub rgb: bool,
    /// Colour profile to pass on to the finished file, if there was one.
    pub profile: Option<Vec<u8>>,
}

impl Sheet {
    pub fn new(width: usize, height: usize) -> Self {
        let pixels = vec![[0; 5]; width * height];
        Self { width, height, pixels, marks: Vec::new(), under_marks: Vec::new(), rgb: false, profile: None }
    }

    /// An empty one for a part of this sheet, with the same kind of colours.
    pub fn part(&self, width: usize, height: usize) -> Self {
        Self { rgb: self.rgb, ..Self::new(width, height) }
    }

    /// How a colour on this sheet looks on screen.
    pub fn seen(&self, ink: [u8; 4]) -> [f32; 3] {
        if self.rgb { std::array::from_fn(|i| 255.0 - f32::from(ink[i])) } else { screen(ink) }
    }

    /// The same for many, which is faster.
    pub fn all_seen(&self, inks: &[[u8; 4]]) -> Vec<[f32; 3]> {
        const MANY: usize = 512;
        let mut all = vec![[0.0; 3]; inks.len()];
        let (parts, rest) = all.as_chunks_mut::<MANY>();
        let (some, other) = inks.as_chunks::<MANY>();
        parts.par_iter_mut().zip(some).for_each(|(seen, inks)| *seen = self.row_seen(inks));
        rest.iter_mut().zip(other).for_each(|(seen, &ink)| *seen = self.seen(ink));
        all
    }

    pub fn row_seen<const N: usize>(&self, inks: &[[u8; 4]; N]) -> [[f32; 3]; N] {
        const MANY: usize = 8;
        let mut all = [[0.0; 3]; N];
        let mut last = ([[0; 4]; MANY], [self.seen([0; 4]); MANY]);
        let (seen, rest) = all.as_chunks_mut::<MANY>();
        let (some, other) = inks.as_chunks::<MANY>();
        for (seen, inks) in seen.iter_mut().zip(some) {
            // Next to each other they are often the same.
            if *inks != last.0 {
                last = (*inks, if self.rgb { inks.map(|ink| self.seen(ink)) } else { screens(*inks) });
            }
            *seen = last.1;
        }
        rest.iter_mut().zip(other).for_each(|(seen, &ink)| *seen = self.seen(ink));
        all
    }

    /// The same as `visible` for pixels next to each other.
    pub fn visible_row(&self, from: usize, row: &mut [[u8; 4]]) {
        const MANY: usize = 8;
        let pixels = &self.pixels[from..from + row.len()];
        let (some, other) = pixels.as_chunks::<MANY>();
        let (seen, rest) = row.as_chunks_mut::<MANY>();
        let mut last = ([[0; 5]; MANY], [[0; 4]; MANY]);
        for (seen, pixels) in seen.iter_mut().zip(some) {
            // Next to each other they are often the same.
            if *pixels != last.0 {
                let inks = pixels.map(|[c, m, y, k, _]| [c, m, y, k]);
                let colours = if self.rgb { inks.map(|ink| self.seen(ink)) } else { screens(inks) };
                last = (*pixels, std::array::from_fn(|i| see(colours[i], pixels[i][4])));
            }
            *seen = last.1;
        }
        let at = from + pixels.len() - other.len();
        rest.iter_mut().enumerate().for_each(|(i, seen)| *seen = self.visible(at + i));
    }

    /// Red, green and blue of a pixel already multiplied by the opacity, and the opacity.
    pub fn visible(&self, at: usize) -> [u8; 4] {
        let [c, m, y, k, opacity] = self.pixels[at];
        if opacity == 0 {
            return [0; 4];
        }
        see(self.seen([c, m, y, k]), opacity)
    }
}

fn see(colour: [f32; 3], opacity: u8) -> [u8; 4] {
    if opacity == 0 {
        return [0; 4];
    }
    let part = f32::from(opacity) / 255.0;
    let [r, g, b] = colour.map(|v| (v * part + 0.5) as u8);
    [r, g, b, opacity]
}

/// Puts a colour with opacity 0-1 on top of a pixel.
pub fn paint_over(under: &mut Pixel, ink: [f32; 4], opacity: f32) {
    if opacity <= 0.0 {
        return;
    }
    if opacity >= 1.0 {
        let [c, m, y, k] = ink.map(|ink| (ink + 0.5).clamp(0.0, 255.0) as u8);
        *under = [c, m, y, k, 255];
        return;
    }
    let below = f32::from(under[4]) / 255.0 * (1.0 - opacity);
    let total = opacity + below;
    for (channel, ink) in under.iter_mut().zip(ink) {
        *channel = ((ink * opacity + f32::from(*channel) * below) / total + 0.5).clamp(0.0, 255.0) as u8;
    }
    under[4] = (total * 255.0 + 0.5).min(255.0) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_pixels_look_the_same_as_one_by_one() {
        let mut sheet = Sheet::new(203, 1);
        let mixed = |i: usize| [i * 7, i * 31, i * 3, i / 5, i * 13].map(|v| (v % 256) as u8);
        sheet.pixels.iter_mut().enumerate().for_each(|(i, pixel)| *pixel = if i < 60 { [9, 0, 0, 0, 0] } else { mixed(i) });
        for rgb in [false, true] {
            sheet.rgb = rgb;
            let mut row = [[1; 4]; 200];
            sheet.visible_row(3, &mut row);
            assert!((0..200).all(|i| row[i] == sheet.visible(3 + i)));
        }
    }
}
