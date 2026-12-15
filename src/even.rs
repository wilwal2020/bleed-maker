//! Evens out the colours of the bleed around one logo, for artwork whose edge
//! keeps changing colour.
//!
//! Instead of copying the nearest bit of edge outwards, every place in the bleed
//! gets the colour that most of the edge around it agrees on. Odd bits are
//! outvoted, and the colour changes little by little from place to place.

use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
    ops::Range,
};

use rayon::prelude::*;

type Ink = [u8; 4];

/// How much of the edge is looked at for the least even bleed, in pixels. For
/// the most even one it is all of it.
const SHORTEST: f32 = 6.0;
/// Colours this different (all inks together) count half as much as equal ones.
const ODD: f32 = 45.0;
/// Colours at least this different never mix in the bleed: what comes of that is in neither
/// of them. And how many of the colours around a place are tried.
pub const ALIKE: f32 = 110.0;
const CANDIDATES: usize = 24;
/// Colours count as one when each of their inks is about this close.
const NEARLY_SAME: f32 = 8.0;
/// Further from the artwork, more of the edge counts.
const WIDEN: f32 = 0.7;

/// Edge pixels that lie close together and have about the same colour. One list for each
/// of their numbers, as that is much faster to go through.
struct Bits {
    x: Vec<f32>,
    y: Vec<f32>,
    count: Vec<f32>,
    /// Their colours, and a 1.
    ink: Vec<[f32; 5]>,
    /// Those whose colours are nearly the same are in one group.
    group: Vec<u32>,
    groups: usize,
}

/// The colour of the bleed at places some pixels apart.
pub struct Field {
    /// Colours at least this different do not mix.
    alike: f32,
    left: f32,
    top: f32,
    step: f32,
    wide: usize,
    high: usize,
    /// Empty where there is no bleed.
    inks: Vec<Option<[f32; 4]>>,
}

impl Field {
    /// For the bleed around the edge pixels of a logo. `amount` goes from 0,
    /// follow the edge, to 1, one colour.
    pub fn even(edge: &[(u32, u32, Ink)], bleed: f32, amount: f32) -> Self {
        Self::make(edge, bleed, along(edge, amount), ALIKE, false)
    }

    /// The same, but only right at those edge pixels.
    pub fn even_at_edge(edge: &[(u32, u32, Ink)], bleed: f32, amount: f32) -> Self {
        Self::make(edge, bleed, along(edge, amount), ALIKE, true)
    }

    /// For places up to `around` pixels from these, where the colour of about
    /// `along` pixels to each side counts. Colours never mix that differ by at least
    /// `alike`.
    pub fn new(edge: &[(u32, u32, Ink)], around: f32, along: f32, alike: f32) -> Self {
        Self::make(edge, around, along, alike, false)
    }

    fn make(edge: &[(u32, u32, Ink)], around: f32, along: f32, alike: f32, only_at_edge: bool) -> Self {
        let span = |of: fn(&(u32, u32, Ink)) -> u32| {
            let low = edge.iter().map(of).min().unwrap_or(0) as f32;
            (low, edge.iter().map(of).max().unwrap_or(0) as f32)
        };
        let ((left, right), (top, bottom)) = (span(|p| p.0), span(|p| p.1));

        let step = (along / 3.0).clamp(3.0, 24.0);
        let reach = around + 2.0 * step + 2.0;
        let (left, top) = (left - reach, top - reach);
        let count = |low: f32, high: f32| ((high + reach - low) / step).ceil() as usize + 2;
        let (wide, high) = (count(left, right), count(top, bottom));
        // Where the edge goes from mostly one colour to mostly another, the
        // change would be sudden.
        let times = 2.0 * (along / (3.0 * step)).powi(2);
        let times = (times.round() as usize).clamp(1, 80);

        // The bits lie in squares of this size, to find those close by. Those of squares next
        // to each other follow each other.
        let far = reach + 3.0 * along;
        let size = (far / 2.0).max(1.0);
        let square = |x: f32, y: f32| (((x - left) / size) as usize, ((y - top) / size) as usize);
        let (columns, rows) = square(right + reach, bottom + reach);
        let (columns, rows) = (columns + 1, rows + 1);
        let (bits, starts) = bits(edge, (along / 4.0).clamp(2.0, 64.0), columns * rows, |x, y| {
            let (column, row) = square(x, y);
            row * columns + column
        });

        // The places that are close enough to a bit of the edge, and are asked for.
        let mut is_used = vec![false; wide * high];
        let mut last = None;
        let mut use_around = |x: f32, y: f32, far: usize| {
            let place = (((x - left) / step) as usize, ((y - top) / step) as usize);
            if last.replace(place) == Some(place) {
                return;
            }
            let until = |at: usize, count: usize| (at + far + 2).min(count);
            let across = place.0.saturating_sub(far)..until(place.0, wide);
            for row in place.1.saturating_sub(far)..until(place.1, high) {
                is_used[row * wide + across.start..row * wide + across.end].fill(true);
            }
        };
        let far = (reach / step).ceil() as usize;
        if only_at_edge && times < far {
            // Each mixing of them reaches one place further.
            edge.iter().for_each(|&(x, y, _)| use_around(x as f32, y as f32, times));
        } else {
            bits.x.iter().zip(&bits.y).for_each(|(&x, &y)| use_around(x, y, far));
        }
        let used: Vec<usize> = (0..wide * high).filter(|&at| is_used[at]).collect();

        let at = |room: &mut Room, &node: &usize| {
            let (x, y) = (left + (node % wide) as f32 * step, top + (node / wide) as f32 * step);
            let (column, row) = square(x, y);
            let (from, to) = (column.saturating_sub(2).min(columns), (column + 3).min(columns));
            let near = (row.saturating_sub(2)..(row + 3).min(rows)).map(|row| starts[row * columns + from]..starts[row * columns + to]);
            room.ink(&bits, near, [x, y], (reach, along), alike)
        };
        let found: Vec<_> = used.par_iter().with_min_len(64).map_init(|| Room::new(bits.groups), at).collect();
        let mut inks = vec![None; wide * high];
        used.iter().zip(found).for_each(|(&at, ink)| inks[at] = ink);
        soften(&mut inks, wide, &used, times, alike);
        Self { alike, left, top, step, wide, high, inks }
    }

    pub fn at(&self, x: usize, y: usize) -> Ink {
        let (x, y) = ((x as f32 - self.left) / self.step, (y as f32 - self.top) / self.step);
        let (column, row) = (x.max(0.0) as usize, y.max(0.0) as usize);
        let (right, down) = (x - column as f32, y - row as f32);
        let mut corners = [([0.0; 4], 0.0); 4];
        for (corner, (dx, dy, part)) in corners.iter_mut().zip([
            (0, 0, (1.0 - right) * (1.0 - down)),
            (1, 0, right * (1.0 - down)),
            (0, 1, (1.0 - right) * down),
            (1, 1, right * down),
        ]) {
            let (column, row) = ((column + dx).min(self.wide - 1), (row + dy).min(self.high - 1));
            if let Some(ink) = self.inks[row * self.wide + column] {
                *corner = (ink, part);
            }
        }
        // Only the colours that are like each other, of those that cover most.
        let like = |ink: [f32; 4]| corners.iter().filter(move |corner| off(corner.0, ink) < self.alike);
        let most = corners.iter().filter(|corner| corner.1 > 0.0).map(|&(ink, _)| (like(ink).map(|c| c.1).sum::<f32>(), ink));
        let Some((total, ink)) = most.max_by(|a, b| a.0.total_cmp(&b.0)) else { return [0; 4] };
        let mut sum = [0.0; 4];
        like(ink).for_each(|(ink, part)| (0..4).for_each(|i| sum[i] += part * ink[i]));
        sum.map(|v: f32| (v / total.max(1e-6) + 0.5) as u8)
    }
}

/// How far along the edge to look for this amount.
fn along(edge: &[(u32, u32, Ink)], amount: f32) -> f32 {
    let span = |of: fn(&(u32, u32, Ink)) -> u32| {
        (edge.iter().map(of).max().unwrap_or(0) - edge.iter().map(of).min().unwrap_or(0)) as f32
    };
    let longest = span(|p| p.0).hypot(span(|p| p.1)).max(2.0 * SHORTEST) * 2.0;
    SHORTEST.powf(1.0 - amount) * longest.powf(amount)
}

/// Finds things by a number. Much faster than the usual way, which also has to be safe
/// with numbers that someone chose to make it slow.
#[derive(Default)]
pub struct Quick(u64);

impl Hasher for Quick {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, _: &[u8]) {
        unreachable!("only for numbers")
    }

    fn write_u32(&mut self, number: u32) {
        self.write_u64(u64::from(number));
    }

    fn write_u64(&mut self, number: u64) {
        let mixed = number.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = mixed ^ mixed >> 32;
    }
}

pub type ByNumber<K, V> = HashMap<K, V, BuildHasherDefault<Quick>>;

/// The bits, in the order of the squares that they are in, and where each square starts.
fn bits(edge: &[(u32, u32, Ink)], size: f32, squares: usize, square: impl Fn(f32, f32) -> usize) -> (Bits, Vec<usize>) {
    let mut found: ByNumber<u64, usize> = ByNumber::default();
    let mut all: Vec<([f32; 7], usize)> = Vec::new();
    let mut last = None;
    for &(x, y, ink) in edge {
        let [c, m, ye, k] = ink.map(|v| u64::from(v >> 5));
        let key = ((x as f32 / size) as u64) << 38 | ((y as f32 / size) as u64) << 12 | c << 9 | m << 6 | ye << 3 | k;
        let at = match last {
            Some((before, at)) if before == key => at,
            _ => *found.entry(key).or_insert_with(|| {
                all.push(([0.0; 7], 0));
                all.len() - 1
            }),
        };
        last = Some((key, at));
        let [c, m, ye, k] = ink.map(f32::from);
        for (sum, v) in all[at].0.iter_mut().zip([x as f32, y as f32, c, m, ye, k, 1.0]) {
            *sum += v;
        }
    }
    for (sum, place) in &mut all {
        let count = sum[6];
        sum[..6].iter_mut().for_each(|v| *v /= count);
        *place = square(sum[0], sum[1]);
    }
    all.sort_by_key(|bit| bit.1);

    let mut starts = vec![0];
    let mut bits = Bits { x: Vec::new(), y: Vec::new(), count: Vec::new(), ink: Vec::new(), group: Vec::new(), groups: 0 };
    let mut numbers: ByNumber<u32, u32> = ByNumber::default();
    for ([x, y, c, m, ye, k, count], place) in all {
        starts.resize(starts.len().max(place + 1), bits.x.len());
        bits.x.push(x);
        bits.y.push(y);
        bits.count.push(count);
        let ink = [c, m, ye, k];
        bits.ink.push([c, m, ye, k, 1.0]);
        let next = numbers.len() as u32;
        bits.group.push(*numbers.entry(u32::from_le_bytes(ink.map(|v| (v / NEARLY_SAME) as u8))).or_insert(next));
    }
    bits.groups = numbers.len();
    starts.resize(squares + 1, bits.x.len());
    (bits, starts)
}

/// How different two colours are, all inks together.
fn off(a: [f32; 4], b: [f32; 4]) -> f32 {
    (0..4).map(|i| (a[i] - b[i]).abs()).sum()
}

/// `exp` for -30 to 0, in a way that can be done for several numbers at once.
fn exp(x: f32) -> f32 {
    /// Adding this leaves a whole number in the lowest bits.
    const WHOLE: f32 = 12_582_912.0;
    let whole = x * std::f32::consts::LOG2_E + WHOLE;
    let rest = x - (whole - WHOLE) * std::f32::consts::LN_2;
    let part = 1.0 + rest * (1.0 + rest * (0.5 + rest * (1.0 / 6.0 + rest * (1.0 / 24.0 + rest * (1.0 / 120.0 + rest / 720.0)))));
    part * f32::from_bits((whole.to_bits() << 23).wrapping_add(1.0_f32.to_bits()))
}

/// What is needed to find the colour of one place, to use again for the next.
struct Room {
    /// For the bits close by, how much they count.
    parts: Vec<f32>,
    /// The colours of each group mixed, times how much they count, and that.
    sums: Vec<[f32; 5]>,
    /// The groups that are there.
    there: Vec<u32>,
    /// Their colours, ink by ink, and how much each counts.
    inks: [Vec<f32>; 5],
    /// The same as one list, the heaviest first.
    heavy: Vec<[f32; 5]>,
    /// How much all from each step of `LANES` on count together.
    rest: Vec<f32>,
}

/// How many numbers are added up side by side.
const LANES: usize = 8;

impl Room {
    fn new(groups: usize) -> Self {
        Self { parts: Vec::new(), sums: vec![[0.0; 5]; groups], there: Vec::new(), inks: Default::default(), heavy: Vec::new(), rest: Vec::new() }
    }

    /// The colour at a place that most of the bits in these ranges agree on, if any of them
    /// is close enough to it.
    fn ink(
        &mut self,
        bits: &Bits,
        near: impl Iterator<Item = Range<usize>> + Clone,
        [x, y]: [f32; 2],
        (reach, along): (f32, f32),
        alike: f32,
    ) -> Option<[f32; 4]> {
        self.parts.clear();
        for near in near.clone() {
            let places = bits.x[near.clone()].iter().zip(&bits.y[near]);
            self.parts.extend(places.map(|(bx, by)| (bx - x) * (bx - x) + (by - y) * (by - y)));
        }
        let (some, rest) = self.parts.as_chunks::<LANES>();
        let nearest = some.iter().fold([f32::MAX; LANES], |least, some| std::array::from_fn(|i| if some[i] < least[i] { some[i] } else { least[i] }));
        let nearest = nearest.iter().chain(rest).copied().fold(f32::MAX, f32::min);
        if nearest.sqrt() > reach {
            return None;
        }
        let spread = -1.0 / (2.0 * (along * along + nearest * WIDEN * WIDEN));
        self.parts.iter_mut().for_each(|part| {
            let power = (*part - nearest) * spread;
            *part = exp(if power > -30.0 { power } else { -30.0 });
        });
        let mut parts = self.parts.iter();
        for near in near {
            // The parts last, as it would leave out one of them otherwise.
            let bits = bits.count[near.clone()].iter().zip(&bits.ink[near.clone()]).zip(&bits.group[near]);
            for (((count, ink), &group), part) in bits.zip(parts.by_ref()) {
                let part = part * count;
                if part > 1e-4 {
                    let sum = &mut self.sums[group as usize];
                    if sum[4] == 0.0 {
                        self.there.push(group);
                    }
                    sum.iter_mut().zip(ink).for_each(|(sum, v)| *sum += part * v);
                }
            }
        }
        self.heavy.clear();
        for group in self.there.drain(..) {
            let [c, m, y, k, total] = std::mem::take(&mut self.sums[group as usize]);
            self.heavy.push([c / total, m / total, y / total, k / total, total]);
        }
        Some(if let &[[c, m, y, k, _]] = &self.heavy[..] { [c, m, y, k] } else { self.most_agreed(alike) })
    }

    /// The colour that has most of the others close to it, mixed with those.
    fn most_agreed(&mut self, alike: f32) -> [f32; 4] {
        if self.heavy.len() > CANDIDATES {
            self.heavy.select_nth_unstable_by(CANDIDATES, |a, b| b[4].total_cmp(&a[4]));
        }
        for (i, list) in self.inks.iter_mut().enumerate() {
            list.clear();
            list.extend(self.heavy.iter().map(|ink| ink[i]));
            // What is added to fill it up counts nothing.
            list.resize(list.len().next_multiple_of(LANES), 0.0);
        }
        let mut rest = 0.0;
        self.rest.clear();
        self.rest.extend(self.inks[4].as_chunks::<LANES>().0.iter().rev().map(|parts| {
            rest += parts.iter().sum::<f32>();
            rest
        }));
        self.rest.reverse();

        let (mut most, mut best) = (-1.0, [0.0; 4]);
        for &[c, m, y, k, _] in self.heavy.iter().take(CANDIDATES) {
            if let Some(support) = self.support([c, m, y, k], most) {
                (most, best) = (support, [c, m, y, k]);
            }
        }
        (0..3).fold(best, |ink, _| self.mixed(ink, alike))
    }

    /// How much there is of colours like this one, if that is more than `most`.
    fn support(&self, ink: [f32; 4], most: f32) -> Option<f32> {
        let mut support = 0.0;
        let [c, m, y, k, parts] = self.inks.each_ref().map(|list| list.as_chunks::<LANES>().0);
        for (((((c, m), y), k), parts), rest) in c.iter().zip(m).zip(y).zip(k).zip(parts).zip(&self.rest) {
            // Even if all the others were the same colour.
            if support + rest <= most {
                return None;
            }
            let mut sums = [0.0; LANES];
            for i in 0..LANES {
                let far = (c[i] - ink[0]).abs() + (m[i] - ink[1]).abs() + (y[i] - ink[2]).abs() + (k[i] - ink[3]).abs();
                let far = far * (1.0 / ODD);
                sums[i] = parts[i] / (1.0 + far * far);
            }
            support += sums.iter().sum::<f32>();
        }
        (support > most).then_some(support)
    }

    /// The colours like this one, mixed.
    fn mixed(&self, ink: [f32; 4], alike: f32) -> [f32; 4] {
        let mut sums = [[0.0; LANES]; 5];
        let [c, m, y, k, parts] = self.inks.each_ref().map(|list| list.as_chunks::<LANES>().0);
        for ((((c, m), y), k), parts) in c.iter().zip(m).zip(y).zip(k).zip(parts) {
            for i in 0..LANES {
                let far = (c[i] - ink[0]).abs() + (m[i] - ink[1]).abs() + (y[i] - ink[2]).abs() + (k[i] - ink[3]).abs();
                let off = far * (1.0 / ODD);
                let part = parts[i] / (1.0 + off * off);
                let part = if far < alike { part } else { 0.0 };
                sums[0][i] += part * c[i];
                sums[1][i] += part * m[i];
                sums[2][i] += part * y[i];
                sums[3][i] += part * k[i];
                sums[4][i] += part;
            }
        }
        let [c, m, y, k, total] = sums.map(|sums| sums.iter().sum::<f32>());
        [c, m, y, k].map(|v| v / total.max(1e-9))
    }
}

/// Mixes every place with those around it, this many times. A sudden change stays one.
fn soften(inks: &mut [Option<[f32; 4]>], wide: usize, used: &[usize], times: usize, alike: f32) {
    // Only those that have a colour, along the rows, and where each is along the columns.
    let across: Vec<usize> = used.iter().copied().filter(|&at| inks[at].is_some()).collect();
    let mut all: Vec<[f32; 4]> = across.iter().filter_map(|&at| inks[at]).collect();
    let mut down: Vec<u32> = (0..across.len() as u32).collect();
    down.sort_by_key(|&i| (across[i as usize] % wide, across[i as usize]));
    // Whether the next one is right beside it.
    let beside_next: Vec<bool> =
        across.iter().enumerate().map(|(i, &at)| across.get(i + 1) == Some(&(at + 1)) && (at + 1) % wide != 0).collect();
    let below_next: Vec<bool> = down
        .iter()
        .enumerate()
        .map(|(i, &me)| down.get(i + 1).is_some_and(|&next| across[next as usize] == across[me as usize] + wide))
        .collect();

    let mix = |before: Option<[f32; 4]>, own: [f32; 4], after: Option<[f32; 4]>| {
        let like = |other: Option<[f32; 4]>| match other {
            Some(other) if off(other, own) < alike => other,
            _ => own,
        };
        let (left, right) = (like(before), like(after));
        std::array::from_fn(|c| (left[c] + 2.0 * own[c] + right[c]) / 4.0)
    };
    for _ in 0..times {
        let mut before = None;
        for i in 0..all.len() {
            let (own, has_next) = (all[i], beside_next[i]);
            all[i] = mix(before, own, if has_next { Some(all[i + 1]) } else { None });
            before = has_next.then_some(own);
        }
        let mut before = None;
        for (i, &me) in down.iter().enumerate() {
            let (own, has_next) = (all[me as usize], below_next[i]);
            all[me as usize] = mix(before, own, if has_next { Some(all[down[i + 1] as usize]) } else { None });
            before = has_next.then_some(own);
        }
    }
    across.iter().zip(all).for_each(|(&at, ink)| inks[at] = Some(ink));
}

#[cfg(test)]
mod tests {
    use super::*;

    const PINK: Ink = [0, 80, 10, 0];
    const RED: Ink = [10, 250, 240, 20];

    #[test]
    fn odd_bits_are_outvoted() {
        let edge: Vec<_> = (0..400).map(|x| (x, 50, if x % 100 < 20 { RED } else { PINK })).collect();
        for amount in [0.4, 1.0] {
            let field = Field::even(&edge, 20.0, amount);
            for x in (0..400).step_by(7) {
                let ink = field.at(x, 35);
                assert!(ink.iter().zip(PINK).all(|(a, b)| a.abs_diff(b) < 25), "{amount} {x}: {ink:?}");
            }
        }
        // The least even one still follows the edge.
        let field = Field::even(&edge, 20.0, 0.0);
        assert!(field.at(110, 48)[1] > 200 && field.at(160, 48)[1] < 100);
    }

    #[test]
    fn colours_change_little_by_little() {
        let edge: Vec<_> = (0..600).map(|x| (x, 50, [0, (x / 4) as u8 + (x * 7 % 30) as u8, 0, 0])).collect();
        let field = Field::even(&edge, 30.0, 0.4);
        let step = |x: usize| field.at(x + 1, 30)[1].abs_diff(field.at(x, 30)[1]);
        assert!((0..599).all(|x| step(x) <= 2));
        assert!(field.at(590, 30)[1] > field.at(10, 30)[1] + 60);
    }
}
