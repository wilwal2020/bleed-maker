//! Cleans the edge of one logo. Cutting artwork out often leaves a thin rim of
//! odd colours outside its real outline, or a few stray pixels.
//!
//! The outermost few pixels together show what colour the edge has along each
//! stretch. Those that clearly differ, and have that colour further in behind
//! them, get it too. So do single outermost pixels that stand out. Opacity never
//! changes, so the logo keeps its shape.

use crate::{
    even::Field,
    sheet::{Pixel, Sheet},
};

/// How many pixels, from the edge inwards, show what colour the edge has.
const BAND: usize = 4;
/// How far along the edge to look, in pixels.
const ALONG: f32 = 30.0;
/// Colour difference (all inks together) up to which a pixel stays as it is, and
/// from which it is replaced altogether.
const FINE: f32 = 35.0;
const ODD: f32 = 85.0;
/// Opacity from which a colour can be trusted.
const SOLID: u8 = 200;
/// How far behind an odd pixel the colour of the edge has to be.
const BEHIND: usize = 3;
/// How far outside the artwork its faintest pixels can be.
const OUTSIDE: usize = 2;

/// `edge` has the outermost pixels of the logo, and `depth` is how many pixels
/// from there may change. The sheet is part of a larger one, from `corner`.
pub fn clean(sheet: &mut Sheet, shape: &[bool], edge: &[(u32, u32)], corner: [usize; 2], depth: usize) {
    if edge.is_empty() {
        return;
    }
    let reach = BAND.max(depth + BEHIND);
    let least = |of: fn(&(u32, u32)) -> u32| (edge.iter().map(of).min().unwrap_or(0) as usize).saturating_sub(reach);
    let most = |of: fn(&(u32, u32)) -> u32| edge.iter().map(of).max().unwrap_or(0) as usize + reach + 1;
    let (left, top) = (least(|p| p.0), least(|p| p.1));
    let (right, bottom) = (most(|p| p.0).min(sheet.width), most(|p| p.1).min(sheet.height));
    let wide = right - left;

    // Squared distance to the outermost pixels.
    let mut far = vec![usize::MAX; wide * (bottom - top)];
    for &(x, y) in edge {
        let (x, y) = (x as usize, y as usize);
        for row in y.saturating_sub(reach).max(top)..(y + reach + 1).min(bottom) {
            for column in x.saturating_sub(reach).max(left)..(x + reach + 1).min(right) {
                let slot = &mut far[(row - top) * wide + column - left];
                *slot = (*slot).min(row.abs_diff(y).pow(2) + column.abs_diff(x).pow(2));
            }
        }
    }
    let width = sheet.width;
    let near = far.iter().enumerate().filter(|(_, far)| **far < usize::MAX);
    let near: Vec<_> = near.map(|(i, &far)| (i % wide + left, i / wide + top, (far as f32).sqrt())).collect();

    let band = near.iter().filter_map(|&(x, y, far)| {
        let [c, m, ye, k, opacity] = sheet.pixels[y * width + x];
        let counts = shape[y * width + x] && opacity >= SOLID && far < BAND as f32 - 0.5;
        counts.then_some(((x + corner[0]) as u32, (y + corner[1]) as u32, [c, m, ye, k]))
    });
    let band: Vec<_> = band.collect();
    if band.is_empty() {
        return;
    }
    let field = Field::new(&band, reach as f32, ALONG);

    let difference = |pixel: &Pixel, wanted: [u8; 4]| -> f32 {
        (0..4).map(|i| f32::from(pixel[i].abs_diff(wanted[i]))).sum()
    };
    // How deep the pixels are that have the colour of the edge, in this box.
    let mut line = vec![-1.0_f32; far.len()];
    for &(x, y, far) in near.iter().filter(|(x, y, _)| shape[y * width + x]) {
        let wanted = field.at(x + corner[0], y + corner[1]);
        if difference(&sheet.pixels[y * width + x], wanted) < (FINE + ODD) / 2.0 {
            line[(y - top) * wide + x - left] = far;
        }
    }
    let line_behind = |x: usize, y: usize, far: f32| {
        (y.saturating_sub(BEHIND).max(top)..(y + BEHIND + 1).min(bottom)).any(|row| {
            let row = (row - top) * wide;
            let (from, to) = (x.saturating_sub(BEHIND).max(left), (x + BEHIND + 1).min(right));
            line[row + from - left..row + to - left].iter().any(|&depth| depth > far + 0.5)
        })
    };

    for (x, y, far) in near {
        let at = y * width + x;
        let within = match shape[at] {
            true => far < 0.5 || far < depth as f32 - 0.5 && line_behind(x, y, far),
            false => far <= OUTSIDE as f32,
        };
        let pixel = &mut sheet.pixels[at];
        if !within || pixel[4] == 0 {
            continue;
        }
        let wanted = field.at(x + corner[0], y + corner[1]);
        let part = ((difference(pixel, wanted) - FINE) / (ODD - FINE)).clamp(0.0, 1.0);
        for i in 0..4 {
            let (own, wanted) = (f32::from(pixel[i]), f32::from(wanted[i]));
            pixel[i] = (own + (wanted - own) * part + 0.5) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bleed::{Fix, add_bleed},
        logos::Logos,
    };

    const PINK: Pixel = [5, 85, 10, 0, 255];
    const RED: Pixel = [20, 250, 240, 20, 255];
    const DARK: Pixel = [140, 170, 160, 220, 255];

    /// A dark square with a pink line around it, and a red rim on half of one
    /// side, outside that line.
    fn neon() -> Sheet {
        let mut sheet = Sheet::new(300, 300);
        for (i, pixel) in sheet.pixels.iter_mut().enumerate() {
            let (x, y) = (i % 300, i / 300);
            if !(50..250).contains(&x) || !(50..250).contains(&y) {
                continue;
            }
            *pixel = match (x - 50).min(249 - x).min(y - 50).min(249 - y) {
                0 if x == 50 && (120..150).contains(&y) => RED,
                0..4 => PINK,
                _ => DARK,
            };
        }
        sheet
    }

    #[test]
    fn a_rim_of_odd_pixels_gets_the_colour_of_the_line() {
        let original = neon();
        let logos = Logos::find(&original);
        let made = |clean| {
            let mut sheet = original.clone();
            add_bleed(&mut sheet, 12.0, &logos, &[Fix { logo: 0, clean, even: None }]);
            sheet.pixels
        };
        let close = |a: Pixel, b: Pixel| (0..5).all(|i| a[i].abs_diff(b[i]) <= 3);
        assert!(close(made(0)[135 * 300 + 50], RED));
        for depth in [1, 2, 5] {
            let pixels = made(depth);
            // The rim is gone, and so is the streak in the bleed.
            assert!((110..160).all(|y| close(pixels[y * 300 + 50], PINK) && close(pixels[y * 300 + 42], PINK)));
            // The line and what is inside it stay exactly as they were.
            assert!((0..pixels.len()).all(|i| ![PINK, DARK].contains(&original.pixels[i])
                || pixels[i] == original.pixels[i]));
        }
    }

    #[test]
    fn a_long_stretch_in_another_colour_is_no_mistake() {
        let mut original = neon();
        for pixel in &mut original.pixels[..150 * 300] {
            if *pixel == PINK || *pixel == RED {
                *pixel = DARK;
            }
        }
        let logos = Logos::find(&original);
        let mut sheet = original.clone();
        add_bleed(&mut sheet, 12.0, &logos, &[Fix { logo: 0, clean: 2, even: None }]);
        // Apart from right where the two colours meet.
        for (from, to) in [(0, 130), (170, 300)] {
            assert!((from * 300..to * 300).all(|i| original.pixels[i][4] == 0 || sheet.pixels[i] == original.pixels[i]));
        }
    }
}
