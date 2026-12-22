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

    /// All of it as `visible` gives it.
    pub fn picture(&self) -> image::RgbaImage {
        let mut bytes = vec![0; self.pixels.len() * 4];
        let (seen, _) = bytes.as_chunks_mut();
        let wide = self.width.max(1);
        seen.par_chunks_mut(wide).enumerate().for_each(|(y, row)| self.visible_row(y * wide, row));
        image::RgbaImage::from_raw(self.width as u32, self.height as u32, bytes).expect("four bytes for each pixel")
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

/// How a colour mixes with what is under it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Blend {
    pub fn from_name(name: &[u8]) -> Option<Self> {
        Some(match name {
            b"Normal" | b"Compatible" => Self::Normal,
            b"Multiply" => Self::Multiply,
            b"Screen" => Self::Screen,
            b"Overlay" => Self::Overlay,
            b"Darken" => Self::Darken,
            b"Lighten" => Self::Lighten,
            b"ColorDodge" => Self::ColorDodge,
            b"ColorBurn" => Self::ColorBurn,
            b"HardLight" => Self::HardLight,
            b"SoftLight" => Self::SoftLight,
            b"Difference" => Self::Difference,
            b"Exclusion" => Self::Exclusion,
            b"Hue" => Self::Hue,
            b"Saturation" => Self::Saturation,
            b"Color" => Self::Color,
            b"Luminosity" => Self::Luminosity,
            _ => return None,
        })
    }

    /// One value, with 1 as white.
    fn one(self, under: f32, over: f32) -> f32 {
        let (b, s) = (under, over);
        match self {
            Self::Multiply => b * s,
            Self::Screen => b + s - b * s,
            Self::Overlay => Self::HardLight.one(s, b),
            Self::Darken => b.min(s),
            Self::Lighten => b.max(s),
            Self::ColorDodge if b == 0.0 => 0.0,
            Self::ColorDodge if s >= 1.0 => 1.0,
            Self::ColorDodge => (b / (1.0 - s)).min(1.0),
            Self::ColorBurn if b >= 1.0 => 1.0,
            Self::ColorBurn if s <= 0.0 => 0.0,
            Self::ColorBurn => 1.0 - ((1.0 - b) / s).min(1.0),
            Self::HardLight if s <= 0.5 => b * 2.0 * s,
            Self::HardLight => Self::Screen.one(b, 2.0 * s - 1.0),
            Self::SoftLight if s <= 0.5 => b - (1.0 - 2.0 * s) * b * (1.0 - b),
            Self::SoftLight => {
                let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
                b + (2.0 * s - 1.0) * (d - b)
            }
            Self::Difference => (b - s).abs(),
            Self::Exclusion => b + s - 2.0 * b * s,
            _ => s,
        }
    }

    fn is_separable(self) -> bool {
        !matches!(self, Self::Hue | Self::Saturation | Self::Color | Self::Luminosity)
    }

    /// Red, green and blue together, for those that mix the hue and lightness.
    fn three(self, b: [f32; 3], s: [f32; 3]) -> [f32; 3] {
        match self {
            Self::Hue => set_lightness(set_saturation(s, saturation(b)), lightness(b)),
            Self::Saturation => set_lightness(set_saturation(b, saturation(s)), lightness(b)),
            Self::Color => set_lightness(s, lightness(b)),
            _ => set_lightness(b, lightness(s)),
        }
    }
}

fn lightness([r, g, b]: [f32; 3]) -> f32 {
    0.3 * r + 0.59 * g + 0.11 * b
}

fn set_lightness(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lightness(c);
    let c = c.map(|v| v + d);
    let l = lightness(c);
    let (low, high) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    c.map(|v| {
        let v = if low < 0.0 { l + (v - l) * l / (l - low) } else { v };
        if high > 1.0 { l + (v - l) * (1.0 - l) / (high - l) } else { v }
    })
}

fn saturation(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_saturation(c: [f32; 3], s: f32) -> [f32; 3] {
    let (low, high) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    if high <= low {
        return [0.0; 3];
    }
    c.map(|v| (v - low) * s / (high - low))
}

/// Puts a colour with opacity 0-1 on top of a pixel, mixed with it in this way.
pub fn blend_over(under: &mut Pixel, ink: [f32; 4], opacity: f32, blend: Blend) {
    if blend == Blend::Normal || under[4] == 0 {
        return paint_over(under, ink, opacity);
    }
    if opacity <= 0.0 {
        return;
    }
    // With 1 as white: inks the other way round.
    let below: [f32; 4] = std::array::from_fn(|i| 1.0 - f32::from(under[i]) / 255.0);
    let over = ink.map(|v| 1.0 - (v / 255.0).clamp(0.0, 1.0));
    let mixed: [f32; 4] = if blend.is_separable() {
        std::array::from_fn(|i| blend.one(below[i], over[i]))
    } else {
        let [r, g, b] = blend.three([below[0], below[1], below[2]], [over[0], over[1], over[2]]);
        // Black goes with the lightness.
        [r, g, b, if blend == Blend::Luminosity { over[3] } else { below[3] }]
    };
    let (a_s, a_b) = (opacity.min(1.0), f32::from(under[4]) / 255.0);
    let a_o = a_s + a_b - a_s * a_b;
    for i in 0..4 {
        let colour = ((1.0 - a_s) * a_b * below[i] + a_s * (1.0 - a_b) * over[i] + a_s * a_b * mixed[i]) / a_o;
        under[i] = ((1.0 - colour) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    }
    under[4] = (a_o * 255.0 + 0.5).min(255.0) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inks_mix_like_they_do_on_paper() {
        // Cyan over yellow makes green with Multiply, and stays cyan without.
        let mut pixel = [0, 0, 255, 0, 255];
        blend_over(&mut pixel, [255.0, 0.0, 0.0, 0.0], 1.0, Blend::Multiply);
        assert_eq!(pixel, [255, 0, 255, 0, 255]);
        let mut pixel = [0, 0, 255, 0, 255];
        blend_over(&mut pixel, [255.0, 0.0, 0.0, 0.0], 1.0, Blend::Normal);
        assert_eq!(pixel, [255, 0, 0, 0, 255]);
        // Screen makes it lighter, and over nothing it is just the colour.
        let mut pixel = [200, 0, 0, 0, 255];
        blend_over(&mut pixel, [100.0, 0.0, 0.0, 0.0], 1.0, Blend::Screen);
        assert!(pixel[0] < 100);
        let mut pixel = [0; 5];
        blend_over(&mut pixel, [100.0, 50.0, 0.0, 0.0], 1.0, Blend::Multiply);
        assert_eq!(pixel, [100, 50, 0, 0, 255]);
    }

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
