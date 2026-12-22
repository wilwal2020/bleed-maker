//! Looks for logos whose bleed has streaks in it.
//!
//! The bleed carries the colours of the edge outwards, so a streak is a short
//! piece of edge with another colour than the edge on both sides of it. Only what
//! lies along the same outline is compared: the other side of a gap, or a separate
//! speck close by, may well have another colour. Where more of the artwork has the
//! odd colour than behind the rest of the edge, it is meant to be there. So is the thin
//! end of a part of the artwork that gets thicker further along the edge.
//!
//! What counts is how much of the bleed is wrong and how clearly that shows. Around a
//! tip the bleed spreads out, so that a few pixels colour a lot of it.
//!
//! How well this works was measured by damaging real logos in many ways, and
//! comparing the bleed with that of the undamaged logo.

use std::{ops::Range, sync::OnceLock};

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
/// Difference on screen from which a colour is another one, and how much more than that
/// counts fully. Two shades of one colour hardly show.
const ODD: f32 = 25.0;
const CLEARLY: f32 = 100.0;
/// From this difference on a streak counts for more, up to double.
const STRONG: f32 = 80.0;
/// How much of the outline has to agree on a colour.
const AGREE: f32 = 0.55;
const FAR_AGREE: f32 = 0.65;
/// The bleed has to have more room than this many pixels to be seen, and is fully
/// seen from the second number.
const ROOM: [f32; 2] = [4.0, 20.0];
/// How far around an edge pixel to look for whether it is on a tip, how far an edge may
/// turn before it is one, and how much more it counts for each radian beyond that.
const TIP: isize = 8;
const TURN: f32 = 0.4;
const FAN: f32 = 3.0;
/// How far to look into the artwork, and how much more of it may have the odd
/// colour than elsewhere along the edge.
const BEHIND: usize = 12;
const MEANT: f32 = 0.3;
/// How many pixels of edge with the same colour to look behind, and at how many places.
const RUN: usize = 300;
const RUN_PLACES: usize = 12;
/// Streaks this close together, in pixels, count as one bad spot.
const SPOT: f32 = 150.0;
/// Along how many edge pixels the colour has to change by `ODD` for a streak. A colour
/// that changes more slowly makes soft bands in the bleed, like a glow, and no streaks.
const SHARP: usize = 4;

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
    /// The worst few spots, the worst first, apart from each other.
    pub spots: Vec<[f32; 2]>,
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

/// The worst few spots, apart from each other, the worst first.
pub fn worst_few(streaks: &[([f32; 2], f32)], most: usize) -> Vec<[f32; 2]> {
    // Enough of them to find the spots, quickly.
    let mut left: Vec<([f32; 2], f32)> = streaks.iter().step_by(streaks.len() / 4000 + 1).copied().collect();
    let mut spots = Vec::new();
    while spots.len() < most && !left.is_empty() {
        let (_, [x, y]) = worst(&left);
        spots.push([x, y]);
        left.retain(|(p, _)| (p[0] - x).hypot(p[1] - y) >= SPOT);
    }
    spots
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
    /// How far along the outline it looks.
    along: usize,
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
        let seen = seen * (1.0 + fan(sheet, shape, places[me]));
        let near = follow(beside, me, along);
        let is_dust = near.len() <= SPECK;
        let near = if is_dust { beside_dust(places, me, &near)? } else { near };
        Some(Self { me, seen, near, is_dust, along })
    }

    /// How many pixels of streaks it stands for with these colours, if any.
    fn streak(&self, artwork: &Artwork, places: &[(u32, u32)], beside: &[[u32; 8]], colours: &Colours, agree: f32) -> Option<(usize, f32)> {
        let (odd, most) = stands_out(colours, self.me, &self.near, if self.is_dust { AGREE } else { agree });
        let is_streak = odd > 0.0
            && (self.is_dust
                || is_sharp(beside, colours, self.me, self.along, most)
                    && !is_meant(artwork, places, colours, self.me, &self.near, beside));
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
    let colours = sheet.all_seen(inks);
    let beside = all_neighbours(places);
    let artwork = Artwork::new(sheet, shape);
    LOOKS.map(|(look, agree)| {
        let spots = (0..places.len()).into_par_iter().filter_map(|me| Spot::new(sheet, shape, places, &beside, me, look));
        spots.filter_map(|spot| spot.streak(&artwork, places, &beside, &colours, agree)).collect()
    })
}

/// The artwork as it looks on screen. Only what is asked for is worked out, in squares, and
/// then kept.
pub struct Artwork<'a> {
    sheet: &'a Sheet,
    shape: &'a [bool],
    squares: Vec<OnceLock<Box<Square>>>,
}

/// How many pixels a square is wide and high, and the colours of those: red, green and blue
/// apart. Outside of the artwork they are further off than any colour.
const SIZE: usize = 32;
const FAR_OFF: f32 = 1e6;
type Square = [[f32; SIZE * SIZE]; 3];

impl<'a> Artwork<'a> {
    pub fn new(sheet: &'a Sheet, shape: &'a [bool]) -> Self {
        let count = sheet.width.div_ceil(SIZE) * sheet.height.div_ceil(SIZE);
        Self { sheet, shape, squares: std::iter::repeat_with(OnceLock::new).take(count).collect() }
    }

    fn square(&self, column: usize, row: usize) -> &Square {
        self.squares[row * self.sheet.width.div_ceil(SIZE) + column].get_or_init(|| {
            let mut square = Box::new([[FAR_OFF; SIZE * SIZE]; 3]);
            let left = column * SIZE;
            for y in 0..SIZE.min(self.sheet.height - row * SIZE) {
                let from = (row * SIZE + y) * self.sheet.width + left;
                let to = from + SIZE.min(self.sheet.width - left);
                if !self.shape[from..to].contains(&true) {
                    continue;
                }
                let mut inks = [[0; 4]; SIZE];
                inks.iter_mut().zip(&self.sheet.pixels[from..to]).for_each(|(ink, &[c, m, ye, k, _])| *ink = [c, m, ye, k]);
                let seen = self.sheet.row_seen(&inks);
                for x in (0..to - from).filter(|x| self.shape[from + x]) {
                    (0..3).for_each(|i| square[i][y * SIZE + x] = seen[x][i]);
                }
            }
            square
        })
    }

    /// How much of the artwork right behind an edge pixel has a colour.
    fn behind(&self, (x, y): (u32, u32), colour: [f32; 3]) -> f32 {
        let span = |v: u32, size: usize| (v as usize).saturating_sub(BEHIND)..(v as usize + BEHIND + 1).min(size);
        let (across, down) = (span(x, self.sheet.width), span(y, self.sheet.height));
        let (mut same, mut all) = (0, 0);
        for row in down.start / SIZE..=(down.end - 1) / SIZE {
            for column in across.start / SIZE..=(across.end - 1) / SIZE {
                let [red, green, blue] = self.square(column, row);
                let part = |span: &Range<usize>, at: usize| span.start.max(at * SIZE) - at * SIZE..span.end.min((at + 1) * SIZE) - at * SIZE;
                let part_across = part(&across, column);
                for y in part(&down, row) {
                    let row = y * SIZE + part_across.start..y * SIZE + part_across.end;
                    let pixels = red[row.clone()].iter().zip(&green[row.clone()]).zip(&blue[row]);
                    for ((r, g), b) in pixels {
                        let far = (r - colour[0]) * (r - colour[0]) + (g - colour[1]) * (g - colour[1]) + (b - colour[2]) * (b - colour[2]);
                        same += i32::from(far < ODD * ODD);
                        all += i32::from(*r < FAR_OFF);
                    }
                }
            }
        }
        same as f32 / all as f32
    }
}

/// The edge of one logo, to look for streaks in it many times with other colours.
/// That is much faster than `streaks`, but takes more memory.
pub struct Outline([Vec<Spot>; 2], Vec<[u32; 8]>);

impl Outline {
    /// `own` tells which edge pixels belong to the logo.
    pub fn new(sheet: &Sheet, shape: &[bool], places: &[(u32, u32)], own: &[bool]) -> Self {
        let beside = all_neighbours(places);
        let spots = LOOKS.map(|(look, _)| {
            let own = (0..places.len()).into_par_iter().filter(|&me| own[me]);
            own.filter_map(|me| Spot::new(sheet, shape, places, &beside, me, look)).collect()
        });
        Self(spots, beside)
    }

    /// How many pixels of streaks there are with these colours on screen. Stops looking once
    /// there are `most` or more, and gives what it found by then.
    pub fn streaks(&self, artwork: &Artwork, places: &[(u32, u32)], colours: &Colours, most: f32) -> f32 {
        let mut worst = 0.0_f32;
        for (spots, (_, agree)) in self.0.iter().zip(LOOKS) {
            if worst >= most {
                break;
            }
            let found = spots.par_iter().filter_map(|spot| spot.streak(artwork, places, &self.1, colours, agree));
            worst = worst.max(found.map(|(_, odd)| odd).collect::<Vec<_>>().iter().sum());
        }
        worst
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
fn room(sheet: &Sheet, shape: &[bool], place: (u32, u32)) -> f32 {
    let (x, y) = outwards(sheet, shape, place);
    let empty = |i: usize| !is_inside(sheet, shape, place, [x * i as f32, y * i as f32]).1;
    let far = (2..ROOM[1] as usize + 2).take_while(|&i| empty(i)).count();
    ((far as f32 - ROOM[0]) / (ROOM[1] - ROOM[0])).clamp(0.0, 1.0)
}

/// The pixel this far from an edge pixel, if it is on the sheet, and whether it is
/// part of a logo. Beyond the sheet there is no room for bleed.
fn is_inside(sheet: &Sheet, shape: &[bool], (x, y): (u32, u32), [dx, dy]: [f32; 2]) -> (Option<usize>, bool) {
    let (x, y) = (x as isize + dx.round() as isize, y as isize + dy.round() as isize);
    let on_sheet = x >= 0 && y >= 0 && x < sheet.width as isize && y < sheet.height as isize;
    let at = on_sheet.then(|| y as usize * sheet.width + x as usize);
    (at, at.is_none_or(|at| shape[at]))
}

/// Which way is out of the logo at an edge pixel, one pixel long.
fn outwards(sheet: &Sheet, shape: &[bool], place: (u32, u32)) -> (f32, f32) {
    let (mut out_x, mut out_y) = (0.0, 0.0);
    for dy in -3..=3 {
        for dx in -3..=3 {
            let (dx, dy) = (dx as f32, dy as f32);
            if !is_inside(sheet, shape, place, [dx, dy]).1 {
                (out_x, out_y) = (out_x + dx, out_y + dy);
            }
        }
    }
    let length = out_x.hypot(out_y).max(1.0);
    (out_x / length, out_y / length)
}

/// How much more bleed an edge pixel gives its colour to than one on a straight edge.
/// Around a tip it spreads out like a fan.
fn fan(sheet: &Sheet, shape: &[bool], (x, y): (u32, u32)) -> f32 {
    let (mut filled, mut all) = (0, 0);
    for dy in -TIP..=TIP {
        for dx in -TIP..=TIP {
            if dx * dx + dy * dy > TIP * TIP {
                continue;
            }
            let (x, y) = (x as isize + dx, y as isize + dy);
            all += 1;
            let inside = x >= 0 && y >= 0 && x < sheet.width as isize && y < sheet.height as isize;
            filled += usize::from(inside && shape[y as usize * sheet.width + x as usize]);
        }
    }
    let turn = std::f32::consts::PI * (1.0 - 2.0 * filled as f32 / all as f32);
    (turn - TURN).max(0.0) * FAN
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

/// How many of the edge pixels around one are compared, at most.
const COMPARED: usize = 104;

/// How much an edge pixel stands out from the colour that most of the edge around it has,
/// and that colour.
fn stands_out(colours: &[[f32; 3]], me: usize, near: &[u32], agreed: f32) -> (f32, [f32; 3]) {
    const LANES: usize = 8;
    let near = near.iter().step_by(near.len() / 100 + 1).map(|&i| colours[i as usize]);
    let count = near.len();
    // Most of the edge is all one colour.
    if near.clone().all(|other| difference(colours[me], other) < ODD / 2.0) {
        return (0.0, colours[me]);
    }
    // Red, green and blue apart. What is added to fill up counts for all colours alike.
    let mut parts = [[[FAR_OFF; LANES]; COMPARED / LANES]; 3];
    near.enumerate().for_each(|(i, colour)| (0..3).for_each(|c| parts[c][i / LANES][i % LANES] = colour[c]));
    let one = |i: usize| parts.each_ref().map(|part| part[i / LANES][i % LANES]);
    let far = |colour: [f32; 3], some: usize| -> [f32; LANES] {
        let [r, g, b] = parts.each_ref().map(|part| &part[some]);
        std::array::from_fn(|i| {
            let [r, g, b] = [r[i] - colour[0], g[i] - colour[1], b[i] - colour[2]];
            (r * r + g * g + b * b).sqrt()
        })
    };
    // The colour that most agree on.
    let (mut least, mut most) = (f32::MAX, [0.0; 3]);
    for i in (0..count).step_by(2) {
        let colour = one(i);
        let mut cost = 0.0;
        for some in 0..count.div_ceil(LANES) {
            cost += far(colour, some).iter().map(|far| if *far < 2.0 * ODD { *far } else { 2.0 * ODD }).sum::<f32>();
            if cost >= least {
                break;
            }
        }
        if cost < least {
            (least, most) = (cost, colour);
        }
    }
    let agree: usize = (0..count.div_ceil(LANES)).map(|some| far(most, some).iter().filter(|far| **far < ODD).count()).sum();
    if (agree as f32) < agreed * count as f32 {
        return (0.0, most);
    }
    let far = difference(colours[me], most);
    (((far - ODD) / CLEARLY).clamp(0.0, 1.0) * (far / STRONG).clamp(1.0, 2.0), most)
}

/// Whether the colour of the edge goes from that of an edge pixel to the one most of the
/// edge has in a few steps, somewhere along the outline.
fn is_sharp(beside: &[[u32; 8]], colours: &[[f32; 3]], me: usize, along: usize, most: [f32; 3]) -> bool {
    let colour = colours[me];
    let way: [f32; 3] = std::array::from_fn(|i| most[i] - colour[i]);
    let length = difference(most, colour).max(1.0);
    // How far a colour has gone from the one of the pixel towards the other.
    let gone = |i: u32| (0..3).map(|c| (colours[i as usize][c] - colour[c]) * way[c]).sum::<f32>() / length;
    // The furthest that it has gone up to each step away.
    let mut furthest = vec![0.0];
    let mut found = vec![me as u32];
    let (mut before, mut last) = (0, 0);
    for step in 1..=along {
        let end = found.len();
        for at in last..end {
            for next in beside[found[at] as usize].into_iter().take_while(|&next| next != NONE) {
                if !found[before..].contains(&next) {
                    found.push(next);
                }
            }
        }
        if found.len() == end {
            break;
        }
        let now = found[end..].iter().map(|&i| gone(i)).fold(furthest[step - 1], f32::max);
        if now - furthest[step.saturating_sub(SHARP)] >= ODD {
            return true;
        }
        if now >= length - ODD / 2.0 {
            return false;
        }
        furthest.push(now);
        (before, last) = (last, end);
    }
    false
}

/// Whether an odd colour is part of the design instead of leftovers. The inside of
/// a logo often shows through a thin outline, so what counts is how much more of
/// the colour there is than behind the rest of the edge.
fn is_meant(
    artwork: &Artwork,
    places: &[(u32, u32)],
    colours: &[[f32; 3]],
    me: usize,
    near: &[u32],
    beside: &[[u32; 8]],
) -> bool {
    let colour = colours[me];
    let own = artwork.behind(places[me], colour);
    // How much of it there is behind the rest of the edge, once that makes a difference.
    let usual = std::cell::OnceCell::new();
    let is_more = |own: f32| {
        own > MEANT
            && own - usual.get_or_init(|| {
                let rest: Vec<usize> =
                    near.iter().map(|&i| i as usize).filter(|&i| difference(colours[i], colour) >= ODD).collect();
                let some = rest.iter().step_by(rest.len() / 8 + 1);
                let mut usual: Vec<f32> = some.map(|&i| artwork.behind(places[i], colour)).collect();
                usual.sort_by(f32::total_cmp);
                usual.get(usual.len() / 2).copied().unwrap_or(0.0)
            }) > MEANT
    };
    if is_more(own) {
        return true;
    }
    if own <= 2.0 * MEANT {
        // The rest of its piece of edge: a part that gets thin belongs to what it is part of.
        let mut run = vec![me as u32];
        let mut last = 0;
        while last < run.len() && run.len() < RUN {
            for next in beside[run[last] as usize].into_iter().take_while(|&next| next != NONE) {
                // Anything found earlier lies a few places back.
                if difference(colours[next as usize], colour) < ODD && !run[last.saturating_sub(24)..].contains(&next) {
                    run.push(next);
                }
            }
            last += 1;
        }
        return run.iter().step_by(run.len() / RUN_PLACES + 1).any(|&i| is_more(artwork.behind(places[i as usize], colour)));
    }
    false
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

    #[test]
    fn a_colour_that_changes_slowly_along_the_edge_gives_no_streaks() {
        // A thin white line that turns light blue along the top, slowly or at once.
        let blue = |ramp: usize| {
            let mut sheet = block(3, PINK, 0);
            sheet.pixels.iter_mut().filter(|pixel| **pixel == PINK).for_each(|pixel| *pixel = [0, 0, 0, 0, 255]);
            for y in 100..103 {
                for x in 200..500usize {
                    let far = x.abs_diff(350);
                    let how = if far < 60 { 1.0 } else { 1.0 - ((far - 60) as f32 / ramp as f32).min(1.0) };
                    sheet.pixels[y * 700 + x] = [(60.0 * how) as u8, (12.0 * how) as u8, 0, 0, 255];
                }
            }
            find_bad(&sheet, &Logos::find(&sheet)).first().map_or(0.0, |bad| bad.score)
        };
        assert!(blue(1) > 20.0 && blue(60) < 5.0, "{} {}", blue(1), blue(60));
    }
}
