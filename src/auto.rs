//! Finds the settings that fix the bleed of one logo.
//!
//! Tries them, and looks for streaks in what comes out the same way as they were found in
//! the first place. Smoothing hides streaks in the bleed, but what caused them is still
//! there: odd pixels on the edge of the logo. So those are cleaned away too, or the bleed
//! starts behind them if the whole edge has them.
//!
//! The bleed should also look like it belongs to the logo. So a colour counts against the
//! settings when the edge has none like it nearby, and less so when it is the steady
//! colour of an outline. Of the settings that do equally well, the one that changes least
//! is used.
//!
//! The weights were chosen with logos whose bleed had gone wrong, and by damaging good
//! ones in many ways and comparing their fixed bleed with that of the undamaged logo.

use rayon::prelude::*;

use crate::{
    bleed::{CONTEXT, Fix, Ink, Ring, cut, edge_colours, find_ring, find_shape, lift_marks, ring_layers},
    clean::clean,
    even::Field,
    follow::{self, DEEPEST, Stretch},
    inset::start_further_in,
    judge::{Artwork, Outline},
    logos::Logos,
    sheet::{Pixel, Sheet},
};

/// How smooth to try to make the bleed: first these, to find out what to do with the
/// edge, and then the others for the best few ways to treat that.
const FIRST: [Option<f32>; 2] = [None, Some(0.35)];
const THEN: [Option<f32>; 4] = [Some(0.2), Some(0.5), Some(0.7), Some(1.0)];
const BEST: usize = 2;
/// How deep to clean the edge, in pixels. Never further in, as there it is more often the
/// artwork that changes.
const CLEAN: usize = 1;
/// How far in the bleed may start, in pixels.
const FURTHEST: usize = 4;
/// Behind leftovers the colour gets steadier with every pixel, and behind a real outline
/// it gets less steady first. It may by this part, and by this much.
const LESS_STEADY: f32 = 1.15;
const A_LITTLE: f32 = 0.02;
/// How much each pixel of streaks counts that is left.
const STREAK: f32 = 3.0;
/// How much it counts for each pixel of edge when the logo has no colour like that of the
/// bleed there, what is added for a colour that is less steady than the steadiest one, and
/// for the one that most of the edge has instead of this bit of it.
const FOREIGN: f32 = 0.6;
const STEADY: f32 = 0.7;
const USUAL: f32 = 0.1;
/// How much it counts when the bleed has another colour than the edge it touches, unless
/// the edge is this steady or more: then that is odd pixels on a good outline.
const RIM: f32 = 0.6;
const OUTLINE: f32 = 0.4;
/// How much any change of the bleed counts, and each pixel of the logo that is painted. It
/// is worse when that was darker than what it becomes, as leftovers are mostly light.
const CHANGED: f32 = 0.02;
const PAINTED: f32 = 0.05;
const DARKER: f32 = 4.0;
/// How much lighter it has to get for that, of 255.
const LIGHTER: f32 = 30.0;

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

    /// How many pixels of streaks there are with these colours on screen, or some number from
    /// `most` on if there are that many.
    fn streaks(&self, artwork: &Artwork, colours: &Vec<[f32; 3]>, most: f32) -> f32 {
        self.outline.streaks(artwork, &self.places, colours, most)
    }

    /// The colours of the bleed once it is smoothed this much.
    fn smooth(&self, inks: &[Ink], bleed: f32, amount: f32) -> Vec<Ink> {
        let [left, top] = self.corner.map(|v| v as u32);
        let edge: Vec<(u32, u32, Ink)> =
            self.own().map(|i| (self.places[i].0 + left, self.places[i].1 + top, inks[i])).collect();
        let field = Field::even_at_edge(&edge, bleed, amount);
        let at = |(i, &ink): (usize, &Ink)| {
            let (x, y) = self.places[i];
            if self.own[i] { field.at((x + left) as usize, (y + top) as usize) } else { ink }
        };
        inks.par_iter().enumerate().with_min_len(256).map(at).collect()
    }
}

/// How clearly one colour differs from another, from 0 to 1.
fn change(sheet: &Sheet, from: Ink, to: Ink) -> f32 {
    if from == to {
        return 0.0;
    }
    differ(sheet.seen(from), sheet.seen(to))
}

/// The same for colours on screen.
fn differ(from: [f32; 3], to: [f32; 3]) -> f32 {
    let far = (0..3).map(|i| (from[i] - to[i]).powi(2)).sum::<f32>().sqrt();
    ((far - 25.0) / 50.0).clamp(0.0, 1.0)
}

/// A way to treat the edge, and what comes of it.
struct Way {
    clean: usize,
    skip: usize,
    /// The colours at the edge, without smoothing.
    inks: Vec<Ink>,
    /// The pixels of the artwork that change. While this is tried on the sheet, what those
    /// were before.
    changed: Vec<(usize, Pixel)>,
    /// What it costs that the artwork changes.
    cost: f32,
}

/// Puts pixels on the sheet, and keeps those that were there. The next time it puts those back.
fn swap(sheet: &mut Sheet, pixels: &mut [(usize, Pixel)]) {
    pixels.iter_mut().for_each(|(at, pixel)| std::mem::swap(&mut sheet.pixels[*at], pixel));
}

/// Finds the best settings for one logo.
struct Search<'a> {
    /// The original, except for the changes of the way that is tried.
    sheet: Sheet,
    edge: Edge,
    /// The edge pixels of the logo.
    own: Vec<usize>,
    /// The colours of the bleed without any fix.
    before: Vec<Ink>,
    /// And as they look on screen.
    seen: Vec<[f32; 3]>,
    /// The colours on screen at each depth, and how steady those are.
    layers: [Vec<[f32; 3]>; DEEPEST + 1],
    stretches: Vec<Stretch>,
    /// What the usual colour of those looks like on screen.
    usual: Vec<[f32; 3]>,
    logos: &'a Logos,
    logo: usize,
}

impl Search<'_> {
    fn unsteady(&self, depth: usize) -> f32 {
        self.own.iter().map(|&i| self.stretches[i].unsteady[depth]).sum::<f32>() / self.own.len() as f32
    }

    /// How many pixels in the bleed may start: not behind a real outline.
    fn furthest(&self) -> usize {
        let most = self.unsteady(0) * LESS_STEADY + A_LITTLE;
        (1..=FURTHEST).take_while(|&depth| self.unsteady(depth) <= most).count()
    }

    /// Cleans or skips this many pixels.
    fn way(&mut self, clean_by: usize, skip: usize) -> Way {
        let Edge { corner, shape, ring, places, .. } = &self.edge;
        let (mut inks, mut changed) = (self.before.clone(), Vec::new());
        if clean_by > 0 {
            let edge: Vec<(u32, u32)> = self.own.iter().map(|&i| places[i]).collect();
            changed = clean(&self.sheet, shape, &edge, *corner, clean_by);
            swap(&mut self.sheet, &mut changed);
            inks = edge_colours(&self.sheet, shape, ring);
            swap(&mut self.sheet, &mut changed);
        } else if skip > 0 {
            changed = start_further_in(&self.sheet, shape, ring, &self.own, &mut inks, skip, (self.logos, self.logo, *corner));
        }
        let light = |ink: Ink| {
            let [r, g, b] = self.sheet.seen(ink);
            0.3 * r + 0.59 * g + 0.11 * b
        };
        let painted = |([c, m, y, k, _], old): (Pixel, Pixel)| {
            let (new, old) = ([c, m, y, k], [old[0], old[1], old[2], old[3]]);
            let part = change(&self.sheet, old, new);
            if part > 0.0 && light(new) - light(old) > LIGHTER { part * DARKER } else { part }
        };
        let pixels = changed.par_iter().map(|&(at, new)| (new, self.sheet.pixels[at]));
        let painted: Vec<f32> = pixels.filter(|(new, old)| new != old && old[4] > 127).map(painted).collect();
        // The least of what makes no difference.
        let cost = PAINTED * painted.iter().sum::<f32>() + 0.01 * (clean_by + skip) as f32;
        Way { clean: clean_by, skip, inks, changed, cost }
    }

    /// What it costs to do it with one of these amounts of smoothing: the least, and for which
    /// of them that is. From `most` on it makes no difference how much it is, so that isn't
    /// worked out any further.
    fn least(&mut self, way: &mut Way, amounts: &[Option<f32>], bleed: f32, most: f32) -> (f32, Option<f32>) {
        swap(&mut self.sheet, &mut way.changed);
        let artwork = Artwork::new(&self.sheet, &self.edge.shape);
        let costs: Vec<_> = amounts.par_iter().map(|&even| (self.cost(way, &artwork, even, bleed, most), even)).collect();
        swap(&mut self.sheet, &mut way.changed);
        costs.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).expect("some")
    }

    /// While its changes are on the sheet. Some number from `most` on if it is that much.
    fn cost(&self, way: &Way, artwork: &Artwork, even: Option<f32>, bleed: f32, most: f32) -> f32 {
        // Without looking at the colours it is this much already.
        let known = way.cost + even.map_or(0.0, |amount| 0.02 * (1.0 + amount));
        if known >= most {
            return known;
        }
        let smooth = even.map(|amount| self.edge.smooth(&way.inks, bleed, amount));
        let inks = smooth.as_deref().unwrap_or(&way.inks);
        let seen = self.sheet.all_seen(inks);
        let touched = |&(x, y): &(u32, u32)| {
            let [c, m, ye, k, _] = self.sheet.pixels[y as usize * self.sheet.width + x as usize];
            [c, m, ye, k]
        };
        let touched = self.sheet.all_seen(&self.edge.places.iter().map(touched).collect::<Vec<_>>());
        let at = |&i: &usize| {
            let Stretch { unsteady, .. } = &self.stretches[i];
            let least = unsteady.iter().copied().fold(f32::MAX, f32::min);
            let steady = |depth: usize| STEADY * (unsteady[depth] - least);
            let ink = seen[i];
            let known = (0..self.layers.len()).map(|depth| differ(self.layers[depth][i], ink) + steady(depth));
            let foreign = known.fold(differ(self.usual[i], ink) + unsteady[0] + USUAL, f32::min).min(1.0);

            let rim = differ(touched[i], ink) * (unsteady[0] / OUTLINE).min(1.0);
            FOREIGN * foreign + RIM * rim + CHANGED * differ(self.seen[i], ink)
        };
        let edge: Vec<f32> = self.own.par_iter().map(at).collect();
        let edge = edge.iter().sum::<f32>();
        // Looking for streaks takes longest, so not if it is too much without them. A little
        // more than that, as it is added up in another order here.
        let enough = (most * 1.001 - known - edge) / STREAK;
        let streaks = if enough > 0.0 { self.edge.streaks(artwork, &seen, enough) } else { 0.0 };
        if streaks >= enough {
            return most * 1.001;
        }
        way.cost + STREAK * streaks + edge + even.map_or(0.0, |amount| 0.02 * (1.0 + amount))
    }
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
    let seen = original.all_seen(&before);
    if edge.streaks(&Artwork::new(&original, &edge.shape), &seen, f32::MIN_POSITIVE) == 0.0 {
        return None;
    }
    let layers = ring_layers(&original, &edge.shape, &edge.ring);
    let lines = follow::outlines(&edge.shape, original.width, original.height, &edge.ring);
    let stretches = follow::stretches(&original, &lines, &layers);
    let layers = layers.map(|inks| original.all_seen(&inks));
    let usual: Vec<Ink> = stretches.iter().map(|stretch| stretch.usual).collect();
    let usual = original.all_seen(&usual);
    let mut search = Search { own: edge.own().collect(), sheet: original, edge, before, seen, layers, stretches, usual, logos, logo };

    let ways = [(0, 0), (CLEAN, 0)].into_iter().chain((1..=search.furthest()).map(|skip| (0, skip)));
    let mut found: Vec<(f32, Option<f32>, Way)> = Vec::new();
    let mut worse = 0;
    for (clean, skip) in ways {
        let mut way = search.way(clean, skip);
        // Whatever the bleed looks like, this can't be one of the best.
        if found.len() == BEST && way.cost >= found[BEST - 1].0 {
            continue;
        }
        let most = if found.len() == BEST { found[BEST - 1].0 } else { f32::INFINITY };
        let (cost, even) = search.least(&mut way, &FIRST, bleed, most);
        found.push((cost, even, way));
        // The others need not stay in memory.
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.truncate(BEST);
        // Still further in rarely gets better than twice worse.
        worse = if skip > 0 && found[0].2.skip != skip { worse + 1 } else { 0 };
        if worse == 2 {
            break;
        }
    }
    // Only what is better than all of them so far makes a difference.
    let mut best = found.first()?.0;
    for (cost, even, way) in &mut found {
        let better = search.least(way, &THEN, bleed, best);
        if better.0 < best {
            (*cost, *even) = better;
            best = better.0;
        }
    }
    let (_, even, way) = found.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
    Some(Fix { clean: way.clean, skip: way.skip, even, ..Fix::nothing(logo) })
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
        assert_eq!(fix.clean, 1, "{fix:?}");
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
