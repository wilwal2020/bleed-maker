//! Cleans the edge of one logo. Cutting artwork out often leaves a thin rim of
//! odd colours outside its real outline, or a few stray pixels.
//!
//! The outermost few pixels together show what colour the edge has along each
//! stretch. Those that clearly differ, and have that colour further in behind
//! them, get it too. So do single outermost pixels that stand out. Opacity never
//! changes, so the logo keeps its shape.
//!
//! An outline of only a pixel or two differs from what is behind it as well. But
//! it has the same colour as the outermost pixels further along the edge, so there
//! those show the colour.

use rayon::prelude::*;

use crate::{
    bleed::{Ring, RingPixel},
    even::{ALIKE, Field},
    near::in_bands,
    sheet::{Pixel, Sheet},
};

/// How many pixels, from the edge inwards, show what colour the edge has.
const BAND: usize = 4;
/// How far along the edge to look, in pixels.
const ALONG: f32 = 30.0;
/// The same, for the colour of only the outermost pixels.
const FAR_ALONG: f32 = 90.0;
/// How much better that one has to fit them to be used.
const BETTER: f32 = 12.0;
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
/// from there may change. The sheet is part of a larger one, from `corner`. Gives the
/// pixels that change, in reading order.
pub fn clean(sheet: &Sheet, shape: &[bool], edge: &[(u32, u32)], corner: [usize; 2], depth: usize) -> Vec<(usize, Pixel)> {
    if edge.is_empty() {
        return Vec::new();
    }
    let reach = BAND.max(depth + BEHIND);
    let least = |of: fn(&(u32, u32)) -> u32| (edge.iter().map(of).min().unwrap_or(0) as usize).saturating_sub(reach);
    let most = |of: fn(&(u32, u32)) -> u32| edge.iter().map(of).max().unwrap_or(0) as usize + reach + 1;
    let (left, top) = (least(|p| p.0), least(|p| p.1));
    let (right, bottom) = (most(|p| p.0).min(sheet.width), most(|p| p.1).min(sheet.height));
    let wide = right - left;

    // Everything close to the outermost pixels, and how far it is from them.
    let width = sheet.width;
    let ring = Ring::new(edge.iter().map(|&(x, y)| RingPixel { x: x - left as u32, y: y - top as u32 }).collect(), bottom - top);
    let near = in_bands(&ring, [wide, bottom - top], reach, |rows, far| {
        let near = far.iter().enumerate().filter(|(_, found)| found.0 < u32::MAX);
        near.map(|(i, found)| (i % wide + left, rows.start + i / wide + top, (found.0 as f32).sqrt())).collect::<Vec<_>>()
    });
    let near = near.concat();

    let band = near.iter().filter_map(|&(x, y, far)| {
        let [c, m, ye, k, opacity] = sheet.pixels[y * width + x];
        let counts = shape[y * width + x] && opacity >= SOLID && far < BAND as f32 - 0.5;
        counts.then_some(((x + corner[0]) as u32, (y + corner[1]) as u32, [c, m, ye, k]))
    });
    let band: Vec<_> = band.collect();
    if band.is_empty() {
        return Vec::new();
    }
    let field = Field::new(&band, reach as f32, ALONG, ALIKE);

    let difference = |pixel: &Pixel, wanted: [u8; 4]| -> f32 {
        (0..4).map(|i| f32::from(pixel[i].abs_diff(wanted[i]))).sum()
    };
    let outermost: Vec<(u32, u32, Pixel)> = edge
        .iter()
        .map(|&(x, y)| (x + corner[0] as u32, y + corner[1] as u32, sheet.pixels[y as usize * width + x as usize]))
        .collect();
    let outer: Vec<_> = outermost.iter().map(|&(x, y, [c, m, ye, k, _])| (x, y, [c, m, ye, k])).collect();
    let outer = Field::new(&outer, reach as f32, FAR_ALONG, ALIKE);
    let is_thin = outermost.par_iter().map(|&(x, y, pixel)| {
        let [outer, field] = [&outer, &field].map(|from| difference(&pixel, from.at(x as usize, y as usize)));
        // Where the outermost pixels agree, both may fit, and those can be a thin outline.
        (x, y, [if field > outer + BETTER || outer < FINE { 255 } else { 0 }, 0, 0, 0])
    });
    let is_thin = Field::new(&is_thin.collect::<Vec<_>>(), reach as f32, ALONG, f32::MAX);
    let wanted_at = |x: usize, y: usize| {
        let (x, y) = (x + corner[0], y + corner[1]);
        if is_thin.at(x, y)[0] > 127 { outer.at(x, y) } else { field.at(x, y) }
    };
    // How deep the pixels are that have the colour of the edge, in this box.
    let in_shape = near.par_iter().filter(|(x, y, _)| shape[y * width + x]);
    let is_line = |(x, y, _): &&(usize, usize, f32)| {
        difference(&sheet.pixels[y * width + x], wanted_at(*x, *y)) < (FINE + ODD) / 2.0
    };
    // One more than that, as memory with only zeros costs nothing.
    let mut line = vec![0.0_f32; wide * (bottom - top)];
    for &(x, y, far) in in_shape.filter(is_line).collect::<Vec<_>>() {
        line[(y - top) * wide + x - left] = far + 1.0;
    }
    let line_behind = |x: usize, y: usize, far: f32| {
        (y.saturating_sub(BEHIND).max(top)..(y + BEHIND + 1).min(bottom)).any(|row| {
            let row = (row - top) * wide;
            let (from, to) = (x.saturating_sub(BEHIND).max(left), (x + BEHIND + 1).min(right));
            line[row + from - left..row + to - left].iter().any(|&depth| depth > far + 1.5)
        })
    };

    let change = |(x, y, far): (usize, usize, f32)| {
        let at = y * width + x;
        let within = match shape[at] {
            true => far < 0.5 || far < depth as f32 - 0.5 && line_behind(x, y, far),
            false => far <= OUTSIDE as f32,
        };
        let mut pixel = sheet.pixels[at];
        if !within || pixel[4] == 0 {
            return None;
        }
        let wanted = wanted_at(x, y);
        let part = ((difference(&pixel, wanted) - FINE) / (ODD - FINE)).clamp(0.0, 1.0);
        for i in 0..4 {
            let (own, wanted) = (f32::from(pixel[i]), f32::from(wanted[i]));
            pixel[i] = (own + (wanted - own) * part + 0.5) as u8;
        }
        (part > 0.0).then_some((at, pixel))
    };
    near.into_par_iter().filter_map(change).collect()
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
            add_bleed(&mut sheet, 12.0, &logos, &[Fix { clean, ..Fix::nothing(0) }]);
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
    fn a_thin_outline_stays() {
        for thick in [1, 2] {
            let mut original = neon();
            for (i, pixel) in original.pixels.iter_mut().enumerate().filter(|(_, pixel)| pixel[4] > 0) {
                let (x, y) = (i % 300, i / 300);
                let deep = (x - 50).min(249 - x).min(y - 50).min(249 - y);
                let odd = deep == 0 && x == 50 && (120..150).contains(&y);
                *pixel = if odd { RED } else if deep < thick { PINK } else { DARK };
            }
            let logos = Logos::find(&original);
            for clean in [1, 2, 5] {
                let mut sheet = original.clone();
                add_bleed(&mut sheet, 12.0, &logos, &[Fix { clean, ..Fix::nothing(0) }]);
                for (i, (new, old)) in sheet.pixels.iter().zip(&original.pixels).enumerate().filter(|(_, p)| p.1[4] > 0) {
                    let wanted = if *old == RED { PINK } else { *old };
                    assert!((0..5).all(|c| new[c].abs_diff(wanted[c]) <= 3), "{thick} {clean} {i}: {new:?} {old:?}");
                }
            }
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
        add_bleed(&mut sheet, 12.0, &logos, &[Fix { clean: 2, ..Fix::nothing(0) }]);
        // Apart from right where the two colours meet.
        for (from, to) in [(0, 130), (170, 300)] {
            assert!((from * 300..to * 300).all(|i| original.pixels[i][4] == 0 || sheet.pixels[i] == original.pixels[i]));
        }
    }
}
