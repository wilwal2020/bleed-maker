//! Gives a logo an outline of one solid colour: its bleed, and as much of its own
//! edge as is chosen, so that wrong pixels there are covered.

use std::collections::HashMap;

use rayon::prelude::*;

use crate::{
    bleed::Ink,
    logos::Logos,
    sheet::{Pixel, Sheet},
    vector::ink_from_rgb,
};

/// How far in from the edge the outline goes at first, and at most, in pixels.
pub const DEFAULT_CHOKE: usize = 2;
pub const MOST_CHOKE: usize = 12;

/// The outline of one logo.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Solid {
    /// Red, green and blue as on screen, or nothing for the colour that most of the
    /// edge has.
    pub colour: Option<[u8; 3]>,
    /// How many pixels of the logo itself, from the edge inwards, get the colour too.
    pub choke: usize,
}

impl Solid {
    pub const USUAL: Self = Self { colour: None, choke: DEFAULT_CHOKE };
}

/// Colour difference (all inks together) up to which colours count as the same one.
const ALIKE: i32 = 60;
/// How many of the most common colours to compare.
const CANDIDATES: usize = 12;
/// How far red, green and blue may each be off for an ink to look like a chosen colour.
const LOOKS_LIKE: f32 = 3.0;
/// How many pixels of a logo to look at for such an ink.
const SAMPLES: usize = 250_000;

/// The colour most of these are, without mixing in others.
pub fn most_common(inks: &[Ink]) -> Ink {
    let mut groups: HashMap<Ink, (usize, [u32; 4])> = HashMap::new();
    for ink in inks {
        let (count, sum) = groups.entry(ink.map(|v| v / 24)).or_default();
        *count += 1;
        (0..4).for_each(|i| sum[i] += u32::from(ink[i]));
    }
    // In a fixed order, so that it is always the same one that wins.
    let mut groups: Vec<(Ink, usize, [u32; 4])> = groups.into_iter().map(|(at, (count, sum))| (at, count, sum)).collect();
    groups.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let alike = |middle: Ink| inks.iter().filter(move |ink| difference(**ink, middle) <= ALIKE);
    let middles = groups.iter().take(CANDIDATES).map(|(_, count, sum)| sum.map(|sum| (sum / *count as u32) as u8));
    // The first of the best, so the one with the largest group.
    let best = middles.map(|middle| (alike(middle).count(), middle)).reduce(|best, next| if next.0 > best.0 { next } else { best });
    let Some((_, middle)) = best else { return [0; 4] };
    // The median is one that is really there if most of them are exactly the same.
    let own: Vec<Ink> = alike(middle).copied().collect();
    if own.is_empty() {
        return middle;
    }
    std::array::from_fn(|i| {
        let mut values: Vec<u8> = own.iter().map(|ink| ink[i]).collect();
        let half = values.len() / 2;
        *values.select_nth_unstable(half).1
    })
}

fn difference(a: Ink, b: Ink) -> i32 {
    (0..4).map(|i| (i32::from(a[i]) - i32::from(b[i])).abs()).sum()
}

/// The ink for a colour that was chosen on screen. If the logo has one that looks the
/// same it is that one, as the two would print differently otherwise. The sheet is part
/// of a larger one, from `corner`.
pub fn ink_like(sheet: &Sheet, corner: [usize; 2], logos: &Logos, logo: usize, colour: [u8; 3]) -> Ink {
    let [left, top, right, bottom] = logos.area(logo);
    let step = (((right - left) * (bottom - top)) as f32 / SAMPLES as f32).sqrt().ceil().max(1.0) as usize;
    let mut count: HashMap<Ink, usize> = HashMap::new();
    for y in (top..bottom).step_by(step) {
        for x in (left..right).step_by(step) {
            if logos.of(x, y) == Some(logo)
                && let Some(&[c, m, ye, k, opacity]) = sheet.pixels.get((y - corner[1]) * sheet.width + x - corner[0])
                && opacity >= 250
            {
                *count.entry([c, m, ye, k]).or_default() += 1;
            }
        }
    }
    let looks_like = |ink: &Ink| {
        let seen = sheet.seen(*ink);
        (0..3).all(|i| (seen[i] - f32::from(colour[i])).abs() <= LOOKS_LIKE)
    };
    let found = count.into_par_iter().filter(|(ink, _)| looks_like(ink)).max_by_key(|&(ink, count)| (count, ink));
    match found {
        Some((ink, _)) => ink,
        None if sheet.rgb => [255 - colour[0], 255 - colour[1], 255 - colour[2], 0],
        None => ink_from_rgb(colour.map(|v| f32::from(v) / 255.0)),
    }
}

/// Paints the edge of a logo in one colour, `choke` pixels inwards. `edge` has its
/// outermost pixels.
pub fn paint(sheet: &mut Sheet, shape: &[bool], edge: &[(u32, u32)], choke: usize, ink: Ink, is_own: impl Fn(usize, usize) -> bool) {
    if edge.is_empty() || choke == 0 {
        return;
    }
    let least = |of: fn(&(u32, u32)) -> u32| (edge.iter().map(of).min().unwrap_or(0) as usize).saturating_sub(choke);
    let most = |of: fn(&(u32, u32)) -> u32| edge.iter().map(of).max().unwrap_or(0) as usize + choke + 1;
    let (left, top) = (least(|p| p.0), least(|p| p.1));
    let (right, bottom) = (most(|p| p.0).min(sheet.width), most(|p| p.1).min(sheet.height));
    let wide = right - left;
    // Squared distance to the outermost pixels.
    let mut far = vec![usize::MAX; wide * (bottom - top)];
    for &(x, y) in edge {
        let (x, y) = (x as usize, y as usize);
        for row in y.saturating_sub(choke)..(y + choke + 1).min(bottom) {
            for column in x.saturating_sub(choke)..(x + choke + 1).min(right) {
                let slot = &mut far[(row - top) * wide + column - left];
                *slot = (*slot).min(row.abs_diff(y).pow(2) + column.abs_diff(x).pow(2));
            }
        }
    }
    for (i, &far) in far.iter().enumerate().filter(|(_, far)| **far < usize::MAX) {
        let (x, y) = (i % wide + left, i / wide + top);
        let at = y * sheet.width + x;
        // The fraction gives a smooth inner edge.
        let cover = (choke as f32 - (far as f32).sqrt()).clamp(0.0, 1.0);
        if cover == 0.0 || !shape[at] || !is_own(x, y) {
            continue;
        }
        let pixel: &mut Pixel = &mut sheet.pixels[at];
        for (own, ink) in pixel.iter_mut().zip(ink) {
            *own = (f32::from(*own) + (f32::from(ink) - f32::from(*own)) * cover + 0.5) as u8;
        }
        pixel[4] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bleed::{Fix, add_bleed, outline_colour};

    const PINK: Pixel = [5, 85, 10, 0, 255];
    const RED: Pixel = [20, 250, 240, 20, 255];
    const DARK: Pixel = [140, 170, 160, 220, 255];

    /// How far a pixel is inside the square, from 0 at its edge.
    fn deep(x: usize, y: usize) -> usize {
        (x.wrapping_sub(50)).min(249_usize.wrapping_sub(x)).min(y.wrapping_sub(50)).min(249_usize.wrapping_sub(y))
    }

    /// A dark square with a pink outline of 6 pixels, and wrong red pixels on part of
    /// its edge, 3 deep.
    fn square() -> Sheet {
        let mut sheet = Sheet::new(300, 300);
        for (i, pixel) in sheet.pixels.iter_mut().enumerate() {
            let (x, y) = (i % 300, i / 300);
            if (50..250).contains(&x) && (50..250).contains(&y) {
                *pixel = match deep(x, y) {
                    0..3 if x < 60 && (100..160).contains(&y) => RED,
                    0..6 => PINK,
                    _ => DARK,
                };
            }
        }
        sheet
    }

    fn made(sheet: &Sheet, solid: Solid) -> Sheet {
        let mut sheet = sheet.clone();
        let logos = Logos::find(&sheet);
        // The other two do nothing while this is on.
        add_bleed(&mut sheet, 12.0, &logos, &[Fix { logo: 0, clean: 5, skip: 3, even: Some(0.3), solid: Some(solid), lasso: 0 }]);
        sheet
    }

    #[test]
    fn the_outline_is_one_colour_and_covers_wrong_pixels() {
        let original = square();
        let is_pink = |pixel: Pixel| pixel[..4] == PINK[..4];
        for choke in [0, 3, 4] {
            let sheet = made(&original, Solid { colour: None, choke });
            for (i, pixel) in sheet.pixels.iter().enumerate().filter(|(_, pixel)| pixel[4] > 0) {
                let (x, y) = (i % 300, i / 300);
                let inside = (50..250).contains(&x) && (50..250).contains(&y);
                if !inside {
                    assert!(is_pink(*pixel), "{choke}: bleed at {x} {y} is {pixel:?}");
                } else if deep(x, y) < choke {
                    assert_eq!(*pixel, PINK, "{choke}: edge at {x} {y}");
                } else {
                    assert_eq!(*pixel, original.pixels[i], "{choke}: inside at {x} {y}");
                }
            }
        }
    }

    #[test]
    fn a_chosen_colour_is_used_instead() {
        let original = square();
        let logos = Logos::find(&original);
        // One that is in the logo is that same ink.
        let dark = original.seen([DARK[0], DARK[1], DARK[2], DARK[3]]).map(|v| v.round() as u8);
        assert_eq!(ink_like(&original, [0, 0], &logos, 0, dark), DARK[..4]);
        assert_eq!(made(&original, Solid { colour: Some(dark), choke: 2 }).pixels[150 * 300 + 45], DARK);
        // One that isn't looks the same on screen.
        let ink = ink_like(&original, [0, 0], &logos, 0, [40, 150, 90]);
        assert!(original.seen(ink).iter().zip([40.0, 150.0, 90.0]).all(|(a, b)| (a - b).abs() < 25.0), "{ink:?}");
        let mut rgb = original.clone();
        rgb.rgb = true;
        assert_eq!(ink_like(&rgb, [0, 0], &logos, 0, [40, 150, 90]), [215, 105, 165, 0]);
        // What the button shows.
        let pink = original.seen([PINK[0], PINK[1], PINK[2], PINK[3]]).map(|v| v.round() as u8);
        assert_eq!(outline_colour(&original, [0, 0], &logos, 0), pink);
    }

    #[test]
    fn the_most_common_colour_is_not_a_mix() {
        let mut inks = vec![[0, 200, 100, 0]; 400];
        inks.extend((0..300).map(|i| [200, (i % 7) as u8, 0, 50]));
        inks.extend([[0, 0, 0, 0]; 250]);
        assert_eq!(most_common(&inks), [0, 200, 100, 0]);
        assert_eq!(most_common(&[]), [0; 4]);
    }
}
