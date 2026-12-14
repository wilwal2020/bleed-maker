//! Looks for logos whose bleed has streaks in it.
//!
//! The bleed carries the colours of the edge outwards, so a streak is a short
//! piece of edge with another colour than the edge on both sides of it. Only what
//! lies along the same outline is compared: the other side of a gap, or a separate
//! speck close by, may well have another colour. Where more of the artwork has the
//! odd colour than behind the rest of the edge, it is meant to be there.
//!
//! How well this works was measured by damaging real logos in many ways, and
//! comparing the bleed with that of the undamaged logo.

use rayon::prelude::*;

use crate::sheet::Sheet;

/// How far along the outline to look to each side, in pixels: close by, and far
/// enough for leftovers that are so long that they are most of what is close by.
const ALONG: usize = 80;
const FAR_ALONG: usize = 400;
/// Every how many edge pixels to look, close by and far. Both are prime, see `is_picked`.
const STEP: u32 = 5;
const FAR_STEP: u32 = 11;
/// Loose pieces with at most this many edge pixels are specks of dust, and how far
/// around them to look for the logo they came from.
const SPECK: usize = 24;
const AROUND: u32 = 40;
/// Difference on screen from which a colour is another one. Twice as much counts
/// fully.
const ODD: f32 = 25.0;
/// From this difference on a streak counts for more, up to double.
const STRONG: f32 = 120.0;
/// How much of the outline has to agree on a colour.
const AGREE: f32 = 0.55;
const FAR_AGREE: f32 = 0.65;
/// The bleed has to have more room than this many pixels to be seen, and is fully
/// seen from the second number.
const ROOM: [f32; 2] = [4.0, 20.0];
/// How far to look into the artwork, and how much more of it may have the odd
/// colour than elsewhere along the edge.
const BEHIND: isize = 12;
const MEANT: f32 = 0.3;
/// Streaks this close together, in pixels, count as one bad spot.
const SPOT: f32 = 150.0;

/// A logo with streaks.
#[derive(Clone, Debug)]
pub struct Bad {
    pub logo: usize,
    /// About how many pixels of streaks its worst spot has. Those that hardly show
    /// count less, those with a strong contrast more.
    pub score: f32,
    /// The worst spot on the sheet, in the middle of its streaks.
    pub spot: [f32; 2],
    /// Left, top, right and bottom of the logo.
    pub area: [usize; 4],
}

/// The edge pixels to look at. Taking every fifth from the list would leave out the
/// same side of a logo row after row. Like this, with a prime step, one in every
/// `step` is taken whichever way the edge runs.
fn is_picked((x, y): (u32, u32), step: u32) -> bool {
    (x + 2 * y) % step == 0
}

/// How bad the worst spot of one logo is, and where it is.
pub fn worst(streaks: &[([f32; 2], f32)]) -> (f32, [f32; 2]) {
    let score = |[x, y]: [f32; 2]| -> f32 {
        let near = streaks.iter().filter(|(p, _)| (p[0] - x).hypot(p[1] - y) < SPOT);
        near.map(|(_, odd)| odd).sum()
    };
    let some = streaks.iter().step_by(streaks.len() / 1000 + 1);
    let worst = some.map(|&(place, _)| (score(place), place)).max_by(|a, b| a.0.total_cmp(&b.0));
    let Some((score, [x, y])) = worst else { return (0.0, [0.0; 2]) };
    let near = streaks.iter().filter(|(p, _)| (p[0] - x).hypot(p[1] - y) < SPOT);
    let (sum, all) = near.fold(([0.0; 2], 0.0), |(sum, all), (p, odd)| ([sum[0] + p[0] * odd, sum[1] + p[1] * odd], all + odd));
    (score, sum.map(|sum| sum / all))
}

/// Colours to compare: one for each edge pixel.
type Colours = Vec<[f32; 3]>;

/// What there is around one of the edge pixels to look at, whatever its colour.
struct Spot {
    me: usize,
    /// How many pixels of edge it stands for, and how well those can be seen.
    seen: f32,
    /// For a speck of dust the edge of the logo it lies beside, and else the edge
    /// pixels up to some way along the outline.
    near: Vec<u32>,
    is_dust: bool,
}

impl Spot {
    fn new(sheet: &Sheet, shape: &[bool], places: &[(u32, u32)], beside: &[[u32; 8]], me: usize, (along, step): (usize, u32)) -> Option<Self> {
        if !is_picked(places[me], step) {
            return None;
        }
        let seen = room(sheet, shape, places[me]) * step as f32;
        if seen == 0.0 {
            return None;
        }
        let near = follow(beside, me, along);
        let is_dust = near.len() <= SPECK;
        let near = if is_dust { beside_dust(places, me, &near)? } else { near };
        Some(Self { me, seen, near, is_dust })
    }

    /// How many pixels of streaks it stands for with these colours, if any.
    fn streak(&self, sheet: &Sheet, shape: &[bool], places: &[(u32, u32)], colours: &Colours, agree: f32) -> Option<(usize, f32)> {
        let odd = stands_out(colours, self.me, &self.near, if self.is_dust { AGREE } else { agree });
        let is_streak = odd > 0.0 && (self.is_dust || !is_meant(sheet, shape, places, colours, self.me, &self.near));
        is_streak.then_some((self.me, odd * self.seen))
    }
}

/// How far along the edge to look and every how many pixels, and how much of it has
/// to agree: for what is close by, and for more of the edge.
const LOOKS: [((usize, u32), f32); 2] = [((ALONG, STEP), AGREE), ((FAR_ALONG, FAR_STEP), FAR_AGREE)];

/// The edge pixels that stand out from the edge around them, and how many pixels of
/// edge each stands for: compared with what is close by, and with more of the edge.
/// `places` is in reading order.
pub fn streaks(sheet: &Sheet, shape: &[bool], places: &[(u32, u32)], inks: &[[u8; 4]]) -> [Vec<(usize, f32)>; 2] {
    let colours: Colours = inks.par_iter().map(|&ink| sheet.seen(ink)).collect();
    let beside = all_neighbours(places);
    LOOKS.map(|(look, agree)| {
        let spots = (0..places.len()).into_par_iter().filter_map(|me| Spot::new(sheet, shape, places, &beside, me, look));
        spots.filter_map(|spot| spot.streak(sheet, shape, places, &colours, agree)).collect()
    })
}

/// The edge of one logo, to look for streaks in it many times with other colours.
/// That is much faster than `streaks`, but takes more memory.
pub struct Outline([Vec<Spot>; 2]);

impl Outline {
    /// `own` tells which edge pixels belong to the logo.
    pub fn new(sheet: &Sheet, shape: &[bool], places: &[(u32, u32)], own: &[bool]) -> Self {
        let beside = all_neighbours(places);
        Self(LOOKS.map(|(look, _)| {
            let own = (0..places.len()).into_par_iter().filter(|&me| own[me]);
            own.filter_map(|me| Spot::new(sheet, shape, places, &beside, me, look)).collect()
        }))
    }

    /// How many pixels of streaks there are with these colours.
    pub fn streaks(&self, sheet: &Sheet, shape: &[bool], places: &[(u32, u32)], inks: &[[u8; 4]]) -> f32 {
        let colours: Colours = inks.par_iter().map(|&ink| sheet.seen(ink)).collect();
        let sums = self.0.iter().zip(LOOKS).map(|(spots, (_, agree))| {
            let found = spots.par_iter().filter_map(|spot| spot.streak(sheet, shape, places, &colours, agree));
            found.map(|(_, odd)| odd).collect::<Vec<_>>().iter().sum()
        });
        sums.fold(0.0, f32::max)
    }
}

/// The edge of the logo that a loose speck lies beside, if there is enough of it.
fn beside_dust(places: &[(u32, u32)], me: usize, speck: &[u32]) -> Option<Vec<u32>> {
    let (x, y) = places[me];
    let mut near = Vec::new();
    for row in (y.saturating_sub(AROUND)..=y + AROUND).step_by(2) {
        let from = places.partition_point(|&(px, py)| (py, px) < (row, x.saturating_sub(AROUND)));
        let found = places.iter().enumerate().skip(from).take_while(|(_, p)| p.1 == row && p.0 <= x + AROUND);
        near.extend(found.map(|(i, _)| i as u32).filter(|i| !speck.contains(i)));
    }
    // Other specks say nothing.
    (near.len() >= SPECK).then_some(near)
}

/// How well the bleed from an edge pixel will be seen, from 0 to 1. In a narrow gap
/// there is hardly any.
fn room(sheet: &Sheet, shape: &[bool], (x, y): (u32, u32)) -> f32 {
    let empty = |dx: f32, dy: f32| {
        let (x, y) = (x as isize + dx.round() as isize, y as isize + dy.round() as isize);
        x >= 0 && y >= 0 && x < sheet.width as isize && y < sheet.height as isize && !shape[y as usize * sheet.width + x as usize]
    };
    let (mut out_x, mut out_y) = (0.0, 0.0);
    for dy in -3..=3 {
        for dx in -3..=3 {
            let (dx, dy) = (dx as f32, dy as f32);
            if empty(dx, dy) {
                (out_x, out_y) = (out_x + dx, out_y + dy);
            }
        }
    }
    let length = out_x.hypot(out_y).max(1.0);
    let far = (2..ROOM[1] as usize + 2).take_while(|&i| empty(out_x / length * i as f32, out_y / length * i as f32)).count();
    ((far as f32 - ROOM[0]) / (ROOM[1] - ROOM[0])).clamp(0.0, 1.0)
}

const NONE: u32 = u32::MAX;

fn all_neighbours(places: &[(u32, u32)]) -> Vec<[u32; 8]> {
    places.par_iter().map(|&place| neighbours(places, place)).collect()
}

/// The edge pixels that touch this one.
fn neighbours(places: &[(u32, u32)], (x, y): (u32, u32)) -> [u32; 8] {
    let mut found = [NONE; 8];
    let mut count = 0;
    for row in y.saturating_sub(1)..=y + 1 {
        let left = x.saturating_sub(1);
        let from = places.partition_point(|&(px, py)| (py, px) < (row, left));
        for (i, &(px, py)) in places.iter().enumerate().skip(from).take(3) {
            if py == row && px <= x + 1 && (px, py) != (x, y) {
                found[count] = i as u32;
                count += 1;
            }
        }
    }
    found
}

/// The edge pixels up to this many steps away along the outline.
fn follow(beside: &[[u32; 8]], me: usize, along: usize) -> Vec<u32> {
    let mut found = vec![me as u32];
    let (mut before, mut last) = (0, 0);
    for _ in 0..along {
        let end = found.len();
        for at in last..end {
            for next in beside[found[at] as usize].into_iter().take_while(|&next| next != NONE) {
                // Anything found earlier lies in the last two steps.
                if !found[before..].contains(&next) {
                    found.push(next);
                }
            }
        }
        if found.len() == end {
            break;
        }
        (before, last) = (last, end);
    }
    found
}

fn difference(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}

fn stands_out(colours: &[[f32; 3]], me: usize, near: &[u32], agreed: f32) -> f32 {
    let near: Vec<[f32; 3]> = near.iter().step_by(near.len() / 100 + 1).map(|&i| colours[i as usize]).collect();
    // Most of the edge is all one colour.
    if near.iter().all(|&other| difference(colours[me], other) < ODD / 2.0) {
        return 0.0;
    }
    // The colour that most agree on.
    let cost = |one: [f32; 3]| -> f32 { near.iter().map(|&other| difference(one, other).min(2.0 * ODD)).sum() };
    let costs = near.iter().step_by(2).map(|&one| (cost(one), one));
    let Some((_, most)) = costs.min_by(|a, b| a.0.total_cmp(&b.0)) else { return 0.0 };
    let agree = near.iter().filter(|&&other| difference(most, other) < ODD).count();
    if (agree as f32) < agreed * near.len() as f32 {
        return 0.0;
    }
    let far = difference(colours[me], most);
    ((far - ODD) / ODD).clamp(0.0, 1.0) * (far / STRONG).clamp(1.0, 2.0)
}

/// Whether an odd colour is part of the design instead of leftovers. The inside of
/// a logo often shows through a thin outline, so what counts is how much more of
/// the colour there is than behind the rest of the edge.
fn is_meant(
    sheet: &Sheet,
    shape: &[bool],
    places: &[(u32, u32)],
    colours: &[[f32; 3]],
    me: usize,
    near: &[u32],
) -> bool {
    let colour = colours[me];
    let own = behind(sheet, shape, places[me], colour);
    if own <= MEANT {
        return false;
    }
    let rest: Vec<usize> =
        near.iter().map(|&i| i as usize).filter(|&i| difference(colours[i], colour) >= ODD).collect();
    let some = rest.iter().step_by(rest.len() / 8 + 1);
    let mut usual: Vec<f32> = some.map(|&i| behind(sheet, shape, places[i], colour)).collect();
    usual.sort_by(f32::total_cmp);
    own - usual.get(usual.len() / 2).copied().unwrap_or(0.0) > MEANT
}

/// How much of the artwork right behind an edge pixel has a colour.
fn behind(sheet: &Sheet, shape: &[bool], (x, y): (u32, u32), colour: [f32; 3]) -> f32 {
    let (mut same, mut all) = (0, 0);
    for dy in -BEHIND..=BEHIND {
        for dx in -BEHIND..=BEHIND {
            let (x, y) = (x as isize + dx, y as isize + dy);
            if x < 0 || y < 0 || x >= sheet.width as isize || y >= sheet.height as isize {
                continue;
            }
            let at = y as usize * sheet.width + x as usize;
            if shape[at] {
                let [c, m, ye, k, _] = sheet.pixels[at];
                all += 1;
                same += usize::from(difference(sheet.seen([c, m, ye, k]), colour) < ODD);
            }
        }
    }
    same as f32 / all as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bleed::find_bad, logos::Logos, sheet::Pixel};

    const PINK: Pixel = [0, 120, 20, 0, 255];
    const DARK: Pixel = [90, 230, 200, 120, 255];

    /// A dark block with a pink line around it, and something at its top.
    fn block(line: usize, odd: Pixel, deep: usize) -> Sheet {
        let mut sheet = Sheet::new(700, 500);
        for y in 100..400 {
            for x in 100..600 {
                let edge = (x - 100).min(599 - x).min(y - 100).min(399 - y);
                let is_odd = (300..330).contains(&x) && y < 100 + deep;
                sheet.pixels[y * 700 + x] = if is_odd { odd } else if edge < line { PINK } else { DARK };
            }
        }
        sheet
    }

    #[test]
    fn leftovers_are_bad_but_the_design_is_not() {
        let find = |sheet: &Sheet| find_bad(sheet, &Logos::find(sheet));
        assert!(find(&block(10, PINK, 0)).is_empty());
        // Two pixels of leftovers in front of the line.
        let bad = find(&block(10, [120, 220, 200, 60, 255], 2));
        assert_eq!(bad.len(), 1);
        assert!((20.0..80.0).contains(&bad[0].score), "{:?}", bad[0]);
        assert!((bad[0].spot[0] - 315.0).abs() < 20.0 && (bad[0].spot[1] - 100.0).abs() < 1.0, "{:?}", bad[0]);
        // A solid part of the logo in another colour.
        assert!(find(&block(10, [200, 0, 200, 0, 255], 60)).is_empty());
        // The inside showing through a thin line.
        assert!(find(&block(5, PINK, 0)).is_empty());
        assert_eq!(find(&block(5, DARK, 3)).len(), 1);
    }

    /// The score of the block with leftovers painted on it.
    fn score(paint: impl Fn(usize, usize) -> bool) -> f32 {
        let mut sheet = block(10, PINK, 0);
        for y in 0..500 {
            for x in 0..700 {
                if paint(x, y) {
                    sheet.pixels[y * 700 + x] = DARK;
                }
            }
        }
        find_bad(&sheet, &Logos::find(&sheet)).first().map_or(0.0, |bad| bad.score)
    }

    #[test]
    fn every_side_counts_the_same() {
        let top = score(|x, y| (300..340).contains(&x) && (100..102).contains(&y));
        let left = score(|x, y| (200..240).contains(&y) && (100..102).contains(&x));
        let right = score(|x, y| (200..240).contains(&y) && (598..600).contains(&x));
        assert!(top > 40.0 && (top - left).abs() < 25.0 && (top - right).abs() < 25.0, "{top} {left} {right}");
    }

    #[test]
    fn long_leftovers_and_dust_are_found_but_not_in_narrow_gaps() {
        let long = score(|x, y| (200..450).contains(&x) && (100..103).contains(&y));
        assert!(long > 150.0, "{long}");
        // Specks beside the block.
        let dust = score(|x, y| (300..420).contains(&x) && x % 20 < 5 && (80..85).contains(&y));
        assert!(dust > 75.0, "{dust}");
        // The side of a slit that the bleed fills at once.
        let slit = |gap: usize| {
            let mut sheet = block(10, PINK, 0);
            for y in 190..310 {
                sheet.pixels[y * 700 + 290..][..gap + 20].fill(PINK);
                if (200..300).contains(&y) {
                    sheet.pixels[y * 700 + 300..][..gap].fill([0; 5]);
                }
                if y > 230 && y < 270 {
                    (298..300).for_each(|x| sheet.pixels[y * 700 + x] = DARK);
                }
            }
            find_bad(&sheet, &Logos::find(&sheet)).first().map_or(0.0, |bad| bad.score)
        };
        assert!(slit(5) < 5.0 && slit(40) > 30.0, "{} {}", slit(5), slit(40));
    }
}
