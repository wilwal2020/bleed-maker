//! Evens out the colours of the bleed around one logo, for artwork whose edge
//! keeps changing colour.
//!
//! Instead of copying the nearest bit of edge outwards, every place in the bleed
//! gets the colour that most of the edge around it agrees on. Odd bits are
//! outvoted, and the colour changes little by little from place to place.

use std::collections::HashMap;

use rayon::prelude::*;

type Ink = [u8; 4];

/// How much of the edge is looked at for the least even bleed, in pixels. For
/// the most even one it is all of it.
const SHORTEST: f32 = 6.0;
/// Colours this different (all inks together) count half as much as equal ones.
const ODD: f32 = 45.0;
/// Further from the artwork, more of the edge counts.
const WIDEN: f32 = 0.7;

/// Edge pixels that lie close together and have about the same colour.
struct Bit {
    x: f32,
    y: f32,
    ink: [f32; 4],
    count: f32,
}

/// The colour of the bleed at places some pixels apart.
pub struct Field {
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
        let span = |of: fn(&(u32, u32, Ink)) -> u32| {
            (edge.iter().map(of).max().unwrap_or(0) - edge.iter().map(of).min().unwrap_or(0)) as f32
        };
        let longest = span(|p| p.0).hypot(span(|p| p.1)).max(2.0 * SHORTEST) * 2.0;
        Self::new(edge, bleed, SHORTEST.powf(1.0 - amount) * longest.powf(amount))
    }

    /// From these pixels, for up to `around` pixels around them. Looks about
    /// `along` pixels along the edge.
    pub fn new(edge: &[(u32, u32, Ink)], around: f32, along: f32) -> Self {
        let span = |of: fn(&(u32, u32, Ink)) -> u32| {
            let low = edge.iter().map(of).min().unwrap_or(0) as f32;
            (low, edge.iter().map(of).max().unwrap_or(0) as f32)
        };
        let ((left, right), (top, bottom)) = (span(|p| p.0), span(|p| p.1));

        let bits = bits(edge, (along / 4.0).clamp(2.0, 64.0));
        let step = (along / 3.0).clamp(3.0, 24.0);
        let reach = around + 2.0 * step + 2.0;
        let (left, top) = (left - reach, top - reach);
        let count = |low: f32, high: f32| ((high + reach - low) / step).ceil() as usize + 2;
        let (wide, high) = (count(left, right), count(top, bottom));

        // The bits in each square of this size, to find those close by.
        let far = reach + 3.0 * along;
        let size = (far / 2.0).max(1.0);
        let square = |x: f32, y: f32| (((x - left) / size) as i32, ((y - top) / size) as i32);
        let mut squares: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, bit) in bits.iter().enumerate() {
            squares.entry(square(bit.x, bit.y)).or_default().push(i);
        }

        let at = |node: usize| {
            let (x, y) = (left + (node % wide) as f32 * step, top + (node / wide) as f32 * step);
            let (column, row) = square(x, y);
            let mut near: Vec<(f32, &Bit)> = Vec::new();
            for row in row - 2..=row + 2 {
                for column in column - 2..=column + 2 {
                    for &i in squares.get(&(column, row)).into_iter().flatten() {
                        near.push(((bits[i].x - x).powi(2) + (bits[i].y - y).powi(2), &bits[i]));
                    }
                }
            }
            let nearest = near.iter().map(|n| n.0).fold(f32::MAX, f32::min);
            if nearest.sqrt() > reach {
                return None;
            }
            let spread = 2.0 * (along * along + nearest * WIDEN * WIDEN);
            near.iter_mut().for_each(|n| n.0 = n.1.count * (-(n.0 - nearest) / spread).exp());
            near.retain(|n| n.0 > 1e-4);
            Some(most_agreed(&near))
        };
        let inks = (0..wide * high).into_par_iter().with_min_len(64).map(at).collect();
        let mut field = Self { left, top, step, wide, high, inks };
        // Where the edge goes from mostly one colour to mostly another, the
        // change would be sudden.
        let times = 2.0 * (along / (3.0 * step)).powi(2);
        (0..(times.round() as usize).clamp(1, 80)).for_each(|_| field.soften());
        field
    }

    /// Mixes every place with those around it.
    fn soften(&mut self) {
        for (next, starts, count) in [(1, self.wide, self.high), (self.wide, 1, self.wide)] {
            let length = if next == 1 { self.wide } else { self.high };
            for line in 0..count {
                let mut before = None;
                for i in 0..length {
                    let at = line * starts + i * next;
                    let Some(own) = self.inks[at] else {
                        before = None;
                        continue;
                    };
                    let after = if i + 1 < length { self.inks[at + next] } else { None };
                    let (left, right) = (before.unwrap_or(own), after.unwrap_or(own));
                    self.inks[at] = Some(std::array::from_fn(|c| (left[c] + 2.0 * own[c] + right[c]) / 4.0));
                    before = Some(own);
                }
            }
        }
    }

    pub fn at(&self, x: usize, y: usize) -> Ink {
        let (x, y) = ((x as f32 - self.left) / self.step, (y as f32 - self.top) / self.step);
        let (column, row) = (x.max(0.0) as usize, y.max(0.0) as usize);
        let (right, down) = (x - column as f32, y - row as f32);
        let (mut sum, mut total) = ([0.0; 4], 0.0);
        for (dx, dy, part) in [
            (0, 0, (1.0 - right) * (1.0 - down)),
            (1, 0, right * (1.0 - down)),
            (0, 1, (1.0 - right) * down),
            (1, 1, right * down),
        ] {
            let (column, row) = ((column + dx).min(self.wide - 1), (row + dy).min(self.high - 1));
            if let Some(ink) = self.inks[row * self.wide + column] {
                total += part;
                (0..4).for_each(|i| sum[i] += part * ink[i]);
            }
        }
        sum.map(|v: f32| (v / total.max(1e-6) + 0.5) as u8)
    }
}

fn bits(edge: &[(u32, u32, Ink)], size: f32) -> Vec<Bit> {
    let mut found: HashMap<(u32, u32, Ink), usize> = HashMap::new();
    let mut bits: Vec<Bit> = Vec::new();
    for &(x, y, ink) in edge {
        let key = ((x as f32 / size) as u32, (y as f32 / size) as u32, ink.map(|v| v >> 5));
        let at = *found.entry(key).or_insert_with(|| {
            bits.push(Bit { x: 0.0, y: 0.0, ink: [0.0; 4], count: 0.0 });
            bits.len() - 1
        });
        let bit = &mut bits[at];
        bit.count += 1.0;
        bit.x += x as f32;
        bit.y += y as f32;
        (0..4).for_each(|i| bit.ink[i] += f32::from(ink[i]));
    }
    for bit in &mut bits {
        bit.x /= bit.count;
        bit.y /= bit.count;
        bit.ink.iter_mut().for_each(|v| *v /= bit.count);
    }
    bits
}

/// The colour that has most of the others close to it. Starts at the average and
/// moves towards the largest group, counting odd colours less and less.
fn most_agreed(near: &[(f32, &Bit)]) -> [f32; 4] {
    let mean = |weight: &dyn Fn(f32) -> f32, from: [f32; 4]| {
        let (mut sum, mut total) = ([0.0; 4], 0.0);
        for (count, bit) in near {
            let off: f32 = (0..4).map(|i| (bit.ink[i] - from[i]).abs()).sum();
            let weight = count * weight(off);
            total += weight;
            (0..4).for_each(|i| sum[i] += weight * bit.ink[i]);
        }
        sum.map(|v: f32| v / total.max(1e-9))
    };
    let mut ink = mean(&|_| 1.0, [0.0; 4]);
    for _ in 0..8 {
        ink = mean(&|off| 1.0 / (off + 8.0), ink);
    }
    for _ in 0..6 {
        ink = mean(&|off| 1.0 / (1.0 + (off / ODD).powi(2)), ink);
    }
    ink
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
