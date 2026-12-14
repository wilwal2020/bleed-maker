//! The whole print sheet as pixels.

use crate::preview::screen;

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

    /// Red, green and blue of a pixel already multiplied by the opacity, and the opacity.
    pub fn visible(&self, at: usize) -> [u8; 4] {
        let [c, m, y, k, opacity] = self.pixels[at];
        if opacity == 0 {
            return [0; 4];
        }
        let part = f32::from(opacity) / 255.0;
        let [r, g, b] = self.seen([c, m, y, k]).map(|v| (v * part + 0.5) as u8);
        [r, g, b, opacity]
    }
}

/// Puts a colour with opacity 0-1 on top of a pixel.
pub fn paint_over(under: &mut Pixel, ink: [f32; 4], opacity: f32) {
    if opacity <= 0.0 {
        return;
    }
    let below = f32::from(under[4]) / 255.0 * (1.0 - opacity);
    let total = opacity + below;
    for (channel, ink) in under.iter_mut().zip(ink) {
        *channel = ((ink * opacity + f32::from(*channel) * below) / total + 0.5).clamp(0.0, 255.0) as u8;
    }
    under[4] = (total * 255.0 + 0.5).min(255.0) as u8;
}
