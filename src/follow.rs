//! Follows the outline of the artwork, to find out how steady its colour is.
//!
//! A real outline has one colour that goes on and on. What is left of a background is
//! mixed with the artwork in front of it, a little more here and a little less there,
//! and the steady colour only starts behind it.

use rayon::prelude::*;

use crate::{
    bleed::{Ink, Ring},
    sheet::Sheet,
};

/// How many pixels in from the edge to look.
pub const DEEPEST: usize = 6;

/// Every outline as the numbers of its ring pixels, in order. Goes around and ends
/// where it started.
pub fn outlines(shape: &[bool], wide: usize, high: usize, ring: &Ring) -> Vec<Vec<u32>> {
    let inside = |x: isize, y: isize| x >= 0 && y >= 0 && x < wide as isize && y < high as isize && shape[y as usize * wide + x as usize];
    let places: Vec<(u32, u32)> = ring.places().collect();
    // Which sides of each ring pixel were passed. The sides are top, right, bottom and left.
    let mut passed = vec![0_u8; places.len()];
    const OUT: [(isize, isize); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];
    const ON: [(isize, isize); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
    let mut found = Vec::new();
    for start in 0..places.len() {
        for side in 0..OUT.len() {
            let (sx, sy) = (places[start].0 as isize, places[start].1 as isize);
            if passed[start] & 1 << side != 0 || inside(sx + OUT[side].0, sy + OUT[side].1) {
                continue;
            }
            let mut line: Vec<u32> = Vec::new();
            let (mut x, mut y, mut to) = (sx, sy, side);
            loop {
                if let Some(at) = ring.number_at(x, y) {
                    passed[at] |= 1 << to;
                    if line.last() != Some(&(at as u32)) {
                        line.push(at as u32);
                    }
                }
                let ahead = (x + ON[to].0, y + ON[to].1);
                let beside = (ahead.0 + OUT[to].0, ahead.1 + OUT[to].1);
                if inside(beside.0, beside.1) {
                    (x, y, to) = (beside.0, beside.1, (to + 3) % 4);
                } else if inside(ahead.0, ahead.1) {
                    (x, y) = ahead;
                } else {
                    to = (to + 1) % 4;
                }
                if (x, y, to) == (sx, sy, side) {
                    break;
                }
            }
            if line.len() > 1 && line.first() == line.last() {
                line.pop();
            }
            found.push(line);
        }
    }
    found
}

/// Every how many pixels along an outline to look, and how far to each side, in pixels.
const EVERY: usize = 16;
const AROUND: usize = 250;
/// How many places on that stretch to compare, and how many pixels along the edge the
/// colour next to each is.
const PLACES: usize = 33;
const NEXT: isize = 3;
/// Colours on screen closer than this are the same.
const SAME: f32 = 40.0;
/// How unsteady an edge has to be before it counts that it is lighter than what is
/// behind it, and the most that can count.
const UNSTEADY: f32 = 0.15;
const LIGHTER: f32 = 0.5;

/// What the edge is like around one of its pixels.
#[derive(Clone, Copy, Default)]
pub struct Stretch {
    /// How unsteady the colour is at each depth, from 0 for one colour to more than 1.
    pub unsteady: [f32; DEEPEST + 1],
    /// The colour that most of the edge has.
    pub usual: Ink,
}

fn off(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}

/// For every ring pixel what the edge around it is like. `layers` has the colours at each
/// depth.
pub fn stretches(sheet: &Sheet, lines: &[Vec<u32>], layers: &[Vec<Ink>; DEEPEST + 1]) -> Vec<Stretch> {
    let seen: Vec<Vec<[f32; 3]>> = layers.iter().map(|inks| sheet.all_seen(inks)).collect();
    let around = |line: &[u32], middle: usize| {
        let at = |i: isize| line[i.rem_euclid(line.len() as isize) as usize] as usize;
        let (middle, reach) = (middle as isize, AROUND.min(line.len() / 2) as isize);
        let places: [isize; PLACES] = std::array::from_fn(|i| middle - reach + 2 * reach * i as isize / (PLACES as isize - 1));
        // Red, green and blue apart, as that is much faster to compare.
        let colours: [[[f32; PLACES]; 3]; DEEPEST + 1] =
            std::array::from_fn(|depth| std::array::from_fn(|c| places.map(|i| seen[depth][at(i)][c])));
        let alike = |depth: usize, one: usize| -> i32 {
            let [r, g, b] = &colours[depth];
            (0..PLACES).map(|i| i32::from((r[i] - r[one]).powi(2) + (g[i] - g[one]).powi(2) + (b[i] - b[one]).powi(2) < SAME * SAME)).sum()
        };
        let light = |depth: usize, i: isize| {
            let [r, g, b] = seen[depth][at(i)];
            0.3 * r + 0.59 * g + 0.11 * b
        };
        let share = |sum: f32| sum / PLACES as f32;
        let unsteady = std::array::from_fn(|depth| {
            let most = (0..PLACES).map(|one| alike(depth, one)).max().unwrap_or(0);
            let steps: f32 = places.iter().map(|&i| off(seen[depth][at(i)], seen[depth][at(i + NEXT)]).min(100.0)).sum();
            let own = 1.0 - share(most as f32) + share(steps) / 100.0;
            // Light and unsteady in front of something darker is what is left of a
            // background.
            let darker = |&i: &isize| (depth + 1..(depth + 4).min(DEEPEST + 1)).map(|behind| light(depth, i) - light(behind, i)).fold(0.0, f32::max);
            let lighter = share(places.iter().map(darker).sum::<f32>()) / 100.0;
            own + lighter.min(LIGHTER) * ((own - UNSTEADY) / 0.2).clamp(0.0, 1.0)
        });
        let usual = (0..PLACES).max_by_key(|&one| alike(0, one)).map_or([0; 4], |one| layers[0][at(places[one])]);
        Stretch { unsteady, usual }
    };
    let mut found = vec![Stretch::default(); layers[0].len()];
    for line in lines {
        let parts: Vec<Stretch> =
            (0..line.len().div_ceil(EVERY)).into_par_iter().map(|part| around(line, part * EVERY + EVERY / 2)).collect();
        line.iter().enumerate().for_each(|(i, &at)| found[at as usize] = parts[i / EVERY]);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bleed::{find_ring, find_shape, ring_layers};

    /// A red block, with its outermost pixels painted.
    fn block(rim: impl Fn(usize, usize, usize) -> Option<Ink>) -> (Sheet, Vec<Stretch>, usize) {
        let mut sheet = Sheet::new(500, 400);
        for y in 50..350 {
            for x in 50..450 {
                let edge = (x - 50).min(449 - x).min(y - 50).min(349 - y);
                let [c, m, ye, k] = rim(edge, x, y).unwrap_or([0, 240, 230, 10]);
                sheet.pixels[y * 500 + x] = [c, m, ye, k, 255];
            }
        }
        let shape = find_shape(&sheet);
        let ring = find_ring(&sheet, &shape);
        let lines = outlines(&shape, 500, 400, &ring);
        let layers = ring_layers(&sheet, &shape, &ring);
        let found = stretches(&sheet, &lines, &layers);
        (sheet, found, lines.len())
    }

    #[test]
    fn a_real_outline_is_steady_and_leftovers_are_not() {
        // A thin white line all around.
        let (_, found, lines) = block(|edge, _, _| (edge < 2).then_some([0; 4]));
        assert_eq!(lines, 1);
        assert!(found.iter().all(|s| s.unsteady[0] < 0.1 && s.usual == [0; 4]));
        // The red mixed with white, more in some places than in others.
        let mixed = |x: usize, y: usize| ((x * 7 + y * 13) % 40) as u8 * 6;
        let (_, found, _) = block(|edge, x, y| (edge < 2).then_some([0, mixed(x, y), mixed(x, y), 0]));
        assert!(found.iter().all(|s| s.unsteady[0] > 0.4 && s.unsteady[4] < 0.1));
    }

    #[test]
    fn every_outline_is_followed_once() {
        let mut sheet = Sheet::new(60, 40);
        for y in 5..35 {
            for x in 5..55 {
                let hole = (15..20).contains(&x) && (15..20).contains(&y);
                sheet.pixels[y * 60 + x] = if hole { [0; 5] } else { [0, 0, 0, 255, 255] };
            }
        }
        let shape = find_shape(&sheet);
        let ring = find_ring(&sheet, &shape);
        let mut lines = outlines(&shape, 60, 40, &ring);
        lines.sort_by_key(Vec::len);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].len(), 2 * (50 + 30) - 4);
        let mut all: Vec<u32> = lines.concat();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), ring.places().count());
    }
}
