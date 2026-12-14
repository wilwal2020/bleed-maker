//! Finds the settings that fix the bleed of one logo.
//!
//! Tries them, and looks for streaks in what comes out the same way as they
//! were found in the first place. Smoothing hides streaks in the bleed, but what
//! caused them is still there: a few odd pixels on the edge of the logo. So those
//! are cleaned away too, unless that only makes the edge more uneven. Of the
//! settings that do equally well, the one that changes least is used.
//!
//! The weights were chosen by damaging real logos in many ways, and comparing
//! their fixed bleed with that of the undamaged logo.

use rayon::prelude::*;

use crate::{
    bleed::{CONTEXT, Fix, Ink, Ring, cut, edge_colours, find_ring, find_shape, lift_marks},
    clean::clean,
    even::Field,
    judge::Outline,
    logos::Logos,
    sheet::Sheet,
};

/// How smooth to try to make the bleed. The first ones are enough to find out how
/// deep to clean the edge. After that a little less and a little more are tried, and
/// what lies further that way only as long as it keeps getting better.
const FIRST: [Option<f32>; 2] = [None, Some(0.5)];
const LESS: [f32; 3] = [0.35, 0.2, 0.0];
const MORE: [f32; 2] = [0.7, 1.0];
/// How deep to try to clean the edge, in pixels. First the one that takes odd
/// pixels away and nearly always leaves the rest as it was. Never further in, as
/// there it is more often the artwork that changes.
const USUAL: usize = 2;
const DEPTHS: [usize; 3] = [USUAL, 0, 1];
/// How much it counts when more of the bleed changes than there were streaks.
const BLEED: f32 = 0.1;
/// How much streaks count that are there without smoothing.
const EDGE: f32 = 0.3;
/// How much each odd pixel counts that stays on the edge, compared with that
/// depth, and each one that is cleaned further in.
const LEFT: f32 = 0.1;
const DEEPER: f32 = 0.3;
/// How much any change of the bleed counts, to choose between equals.
const ANY: f32 = 0.03;

/// The edge of one logo.
struct Edge {
    corner: [usize; 2],
    shape: Vec<bool>,
    ring: Ring,
    /// Which edge pixels are its own, and not those of a logo beside it.
    own: Vec<bool>,
    places: Vec<(u32, u32)>,
    outline: Outline,
}

impl Edge {
    fn own(&self) -> impl Iterator<Item = usize> {
        (0..self.own.len()).filter(|&i| self.own[i])
    }

    /// How many pixels of streaks there are with these colours.
    fn streaks(&self, sheet: &Sheet, inks: &[Ink]) -> f32 {
        self.outline.streaks(sheet, &self.shape, &self.places, inks)
    }

    /// The colours of the bleed once it is smoothed this much.
    fn smooth(&self, inks: &[Ink], bleed: f32, amount: f32) -> Vec<Ink> {
        let [left, top] = self.corner.map(|v| v as u32);
        let edge: Vec<(u32, u32, Ink)> =
            self.own().map(|i| (self.places[i].0 + left, self.places[i].1 + top, inks[i])).collect();
        let field = Field::even(&edge, bleed, amount);
        let mut smooth = inks.to_vec();
        for i in self.own() {
            let (x, y) = self.places[i];
            smooth[i] = field.at((x + left) as usize, (y + top) as usize);
        }
        smooth
    }
}

/// How clearly one colour differs from another, from 0 to 1.
fn change(sheet: &Sheet, from: Ink, to: Ink) -> f32 {
    if from == to {
        return 0.0;
    }
    let (from, to) = (sheet.seen(from), sheet.seen(to));
    let far = (0..3).map(|i| (from[i] - to[i]).powi(2)).sum::<f32>().sqrt();
    ((far - 25.0) / 50.0).clamp(0.0, 1.0)
}

/// The best settings for a logo with this much bleed, in pixels. None if it has no
/// streaks, and nothing to do if no setting makes it better. `sheet` is the same
/// as for `change_bleed`.
pub fn auto_fix(sheet: &Sheet, corner: [usize; 2], bleed: f32, logos: &Logos, logo: usize) -> Option<Fix> {
    let ([left, top], mut original) = cut(sheet, corner, logos.area(logo), CONTEXT);
    lift_marks(&mut original);
    let shape = find_shape(&original);
    let ring = find_ring(&original, &shape);
    let places: Vec<(u32, u32)> = ring.places().collect();
    let is_own = |&(x, y): &(u32, u32)| logos.of(x as usize + left, y as usize + top) == Some(logo);
    let own: Vec<bool> = places.iter().map(is_own).collect();
    let outline = Outline::new(&original, &shape, &places, &own);
    let edge = Edge { corner: [left, top], shape, ring, own, places, outline };

    let before = edge_colours(&original, &edge.shape, &edge.ring);
    let streaks = edge.streaks(&original, &before);
    if streaks == 0.0 {
        return None;
    }
    let own: Vec<(u32, u32)> = edge.own().map(|i| edge.places[i]).collect();
    // What each of these costs, with the edge like this.
    let costs = |cleaned: &Sheet, inks: &[Ink], amounts: &[Option<f32>]| -> Vec<(f32, Option<f32>)> {
        let cost = |&even: &Option<f32>| {
            let smooth = even.map(|amount| edge.smooth(inks, bleed, amount));
            let inks = smooth.as_deref().unwrap_or(inks);
            let changed: f32 = edge.own().map(|i| change(cleaned, before[i], inks[i])).sum();
            let cost = edge.streaks(cleaned, inks)
                + BLEED * (changed - streaks).max(0.0)
                + ANY * changed
                // The least of what makes no difference.
                + even.map_or(0.0, |amount| 0.02 * (1.0 + amount));
            (cost, even)
        };
        amounts.par_iter().map(cost).collect()
    };
    let least = |costs: Vec<(f32, Option<f32>)>| costs.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).expect("some");

    let mut usual = 0.0;
    let mut best: Option<(f32, usize, (f32, Option<f32>), Sheet, Vec<Ink>)> = None;
    for depth in DEPTHS {
        let mut cleaned = original.clone();
        let mut painted = 0.0;
        if depth > 0 {
            clean(&mut cleaned, &edge.shape, &own, edge.corner, depth);
            let pixels = cleaned.pixels.par_iter().zip(&original.pixels);
            painted = pixels
                .filter(|(new, old)| new != old && old[4] > 127)
                .map(|(&[c, m, y, k, _], old)| change(&original, [old[0], old[1], old[2], old[3]], [c, m, y, k]))
                .sum();
        }
        if depth == USUAL {
            usual = painted;
        }
        let artwork = LEFT * (usual - painted).max(0.0)
            + DEEPER * (painted - usual).max(0.0)
            + (0.002 * usual + 0.01) * depth as f32;
        // Whatever the bleed looks like, this can't be the best.
        if best.as_ref().is_some_and(|best| artwork >= best.0) {
            continue;
        }
        let inks = if depth > 0 { edge_colours(&cleaned, &edge.shape, &edge.ring) } else { before.clone() };
        let uneven = EDGE * edge.streaks(&cleaned, &inks);
        let found = least(costs(&cleaned, &inks, &FIRST));
        let cost = artwork + uneven + found.0;
        if best.as_ref().is_none_or(|best| cost < best.0) {
            best = Some((cost, depth, found, cleaned, inks));
        }
    }
    let (_, clean, found, cleaned, inks) = best?;
    let mut best = found;
    let next = costs(&cleaned, &inks, &[Some(LESS[0]), Some(MORE[0])]);
    for (next, further) in next.into_iter().zip([&LESS[1..], &MORE[1..]]) {
        if next.0 >= best.0 {
            continue;
        }
        best = next;
        for &amount in further {
            let next = least(costs(&cleaned, &inks, &[Some(amount)]));
            if next.0 >= best.0 {
                break;
            }
            best = next;
        }
    }
    Some(Fix { logo, clean, even: best.1 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bleed::add_bleed, sheet::Pixel};

    const PINK: Pixel = [0, 120, 20, 0, 255];
    const DARK: Pixel = [90, 230, 200, 120, 255];

    /// A dark block with a pink line of this many pixels around it, and leftovers.
    fn block(line: usize, leftover: bool) -> Sheet {
        let mut sheet = Sheet::new(700, 500);
        for y in 100..400 {
            for x in 100..600 {
                let edge = (x - 100).min(599 - x).min(y - 100).min(399 - y);
                let odd = leftover && (300..345).contains(&x) && y < 100 + line.min(2);
                sheet.pixels[y * 700 + x] = if edge < line && !odd { PINK } else { DARK };
            }
        }
        sheet
    }

    #[test]
    fn odd_pixels_on_the_edge_go_too() {
        let (good, mut bad) = (block(6, false), block(6, false));
        for (from, to) in [(150, 170), (300, 345), (480, 490)] {
            for x in from..to {
                bad.pixels[100 * 700 + x] = DARK;
            }
        }
        let logos = Logos::find(&bad);
        let fix = auto_fix(&bad, [0, 0], 20.0, &logos, 0).unwrap();
        assert!((1..=2).contains(&fix.clean), "{fix:?}");
        add_bleed(&mut bad, 20.0, &logos, &[fix]);
        let pixels = bad.pixels.iter().zip(&good.pixels).filter(|(_, good)| good[4] > 0);
        assert!(pixels.clone().all(|(new, good)| (0..4).all(|i| new[i].abs_diff(good[i]) <= 5)), "{fix:?}");
    }

    #[test]
    fn the_found_settings_take_the_streaks_away() {
        for line in [1, 10] {
            let (good, bad) = (block(line, false), block(line, true));
            let logos = Logos::find(&bad);
            assert_eq!(auto_fix(&good, [0, 0], 20.0, &logos, 0), None);
            let fix = auto_fix(&bad, [0, 0], 20.0, &logos, 0).unwrap();
            assert_ne!(fix, Fix::nothing(0));
            let made = |mut sheet: Sheet, fixes: &[Fix]| {
                add_bleed(&mut sheet, 20.0, &logos, fixes);
                sheet
            };
            let wanted = made(good, &[]);
            // How much of the bleed, and of the thin line, is another colour.
            let wrong = |sheet: &Sheet| {
                let pixels = sheet.pixels.iter().zip(&wanted.pixels).enumerate();
                let outer = pixels.filter(|(i, _)| {
                    let (x, y) = (i % 700, i / 700);
                    !((101..599).contains(&x) && (102..399).contains(&y))
                });
                outer.map(|(_, (a, b))| change(sheet, [a[0], a[1], a[2], a[3]], [b[0], b[1], b[2], b[3]])).sum::<f32>()
            };
            let (before, after) = (wrong(&made(bad.clone(), &[])), wrong(&made(bad, &[fix])));
            assert!(before > 700.0 && after < 0.15 * before, "line {line}: {before} to {after} with {fix:?}");
        }
    }
}
