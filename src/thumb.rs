//! Small pictures of the files, for the list.

use std::cell::OnceCell;

use eframe::egui::{ColorImage, Context, TextureFilter, TextureHandle, TextureOptions, Vec2};

use crate::{
    preview::{Look, visible},
    sheet::Sheet,
};

/// Most pixels across and down. Twice what it takes on an ordinary screen.
const MOST: [f32; 2] = [96.0, 80.0];
/// Every pixel is the average of at most this many by this many.
const SAMPLES: usize = 6;

pub struct Thumb {
    size: [usize; 2],
    pixels: Vec<u8>,
    texture: OnceCell<TextureHandle>,
}

impl Thumb {
    pub fn new(picture: &impl Look) -> Self {
        // The smallest copy that still has enough pixels.
        let enough = |level: &usize| {
            let [wide, high] = picture.level_size(*level);
            wide as f32 >= MOST[0] || high as f32 >= MOST[1]
        };
        let level = (0..=picture.levels()).rev().find(enough).unwrap_or(0);
        let size = picture.level_size(level);
        let pixels = picture.part(level, [0, 0], size);
        Self::sample(size, |at| std::array::from_fn(|i| pixels[at * 4 + i]))
    }

    pub fn of_sheet(sheet: &Sheet) -> Self {
        Self::sample([sheet.width, sheet.height], |at| visible(sheet.pixels[at]))
    }

    fn sample([wide, high]: [usize; 2], pixel: impl Fn(usize) -> [u8; 4]) -> Self {
        let scale = (MOST[0] / wide as f32).min(MOST[1] / high as f32).min(1.0);
        let size = [wide, high].map(|v| (v as f32 * scale).round().max(1.0) as usize);
        // Evenly spread over the part of the picture that becomes one pixel.
        let spots = |at: usize, small: usize, large: usize| {
            let (from, to) = (at * large / small, ((at + 1) * large / small).min(large));
            let count = (to - from).clamp(1, SAMPLES);
            (0..count).map(move |n| from + (2 * n + 1) * (to - from) / (2 * count))
        };
        let mut pixels = Vec::with_capacity(size[0] * size[1] * 4);
        for y in 0..size[1] {
            for x in 0..size[0] {
                let (mut sum, mut count) = ([0u32; 4], 0);
                for row in spots(y, size[1], high) {
                    for column in spots(x, size[0], wide) {
                        let found = pixel(row * wide + column);
                        sum.iter_mut().zip(found).for_each(|(sum, v)| *sum += u32::from(v));
                        count += 1;
                    }
                }
                pixels.extend(sum.map(|sum| ((sum + count / 2) / count) as u8));
            }
        }
        Self { size, pixels, texture: OnceCell::new() }
    }

    pub fn texture(&self, ctx: &Context) -> &TextureHandle {
        self.texture.get_or_init(|| {
            let image = ColorImage::from_rgba_premultiplied(self.size, &self.pixels);
            let options = TextureOptions { mipmap_mode: Some(TextureFilter::Linear), ..TextureOptions::LINEAR };
            ctx.load_texture("thumb", image, options)
        })
    }

    pub fn size(&self) -> Vec2 {
        Vec2::new(self.size[0] as f32, self.size[1] as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::Preview;

    #[test]
    fn a_small_picture_shows_the_whole_sheet() {
        // Pink on the left, empty on the right, and wide or high.
        for (width, height) in [(3000, 1000), (700, 2900), (40, 30)] {
            let mut sheet = Sheet::new(width, height);
            for (i, pixel) in sheet.pixels.iter_mut().enumerate() {
                if i % width < width / 2 {
                    *pixel = [0, 200, 0, 0, 255];
                }
            }
            let shape = width as f32 / height as f32;
            for thumb in [Thumb::of_sheet(&sheet), Thumb::new(&Preview::new(sheet.clone()))] {
                let [wide, high] = thumb.size;
                assert!(wide <= 96 && high <= 80 && (wide as f32 / high as f32 / shape - 1.0).abs() < 0.05);
                let opacity = |x: usize, y: usize| thumb.pixels[(y * wide + x) * 4 + 3];
                assert_eq!([opacity(1, 1), opacity(wide - 2, high - 2)], [255, 0]);
            }
        }
    }
}
