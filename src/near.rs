//! Finds the nearest pixel of the edge for every pixel around it.

use std::ops::Range;

use rayon::prelude::*;

use crate::bleed::Ring;

/// How many rows are done at once. Only for those is it known for every pixel, as that takes
/// a lot of memory.
pub const BAND: usize = 64;

/// Calls `each` with the rows of every band of a sheet, and for all their pixels how far,
/// squared, the nearest ring pixel is and its number.
pub fn in_bands<T: Send>(ring: &Ring, [wide, high]: [usize; 2], reach: usize, each: impl Fn(Range<usize>, &[(u32, u32)]) -> T + Sync) -> Vec<T> {
    let band = |found: &mut Vec<(u32, u32)>, band: usize| {
        let rows = band * BAND..((band + 1) * BAND).min(high);
        nearest(found, ring, wide, rows.clone(), reach);
        each(rows, found)
    };
    (0..high.div_ceil(BAND)).into_par_iter().map_init(Vec::new, band).collect()
}

/// For every pixel in these rows how far, squared, the nearest ring pixel is, and its
/// number. Only those up to `reach` pixels across and down from it are looked at. Of those
/// that are equally near it is the first one.
pub fn nearest(found: &mut Vec<(u32, u32)>, ring: &Ring, wide: usize, rows: Range<usize>, reach: usize) {
    found.clear();
    found.resize(wide * rows.len(), (u32::MAX, 0));
    let (top, bottom, most) = (rows.start as isize, rows.end as isize, reach as isize);
    for y in (top - most).max(0)..bottom + most {
        let row = ring.row(y);
        let xs = |row: Range<usize>| ring.pixels[row].iter().map(|p| p.x as isize);
        let (above, below) = (ring.row(y - 1), ring.row(y + 1));
        // The neighbours, as bits, from the one to the left to the one to the right.
        let beside = |row: &Range<usize>, at: &mut usize, x: isize| {
            *at += xs(row.start + *at..row.end).take_while(|&other| other < x - 1).count();
            xs(row.start + *at..row.end).take(3).take_while(|&other| other <= x + 1).fold(0, |bits, other| bits | 1 << (other - x + 1))
        };
        let (mut at, mut at_above, mut at_below) = (0, 0, 0);
        for number in row.clone() {
            let x = ring.pixels[number].x as isize;
            let (own, up, down) = (beside(&row, &mut at, x), beside(&above, &mut at_above, x), beside(&below, &mut at_below, x));
            // Everything on the other side of the line halfway to a neighbour is nearer to
            // that one. So of most ring pixels only a thin line outwards is left.
            let mut fill = |down_by: isize, left: isize, right: isize| {
                let row = y + down_by;
                if !(top..bottom).contains(&row) {
                    return;
                }
                let (left, right) = (left.max(-x), right.min(wide as isize - 1 - x));
                let at = ((row - top) * wide as isize + x) as usize;
                for across in left..=right {
                    let far = (across * across + down_by * down_by) as u32;
                    let slot = &mut found[at.wrapping_add_signed(across)];
                    if far < slot.0 {
                        *slot = (far, number as u32);
                    }
                }
            };
            let left = if own & 0b001 != 0 { 0 } else { -most };
            let right = if own & 0b100 != 0 { 0 } else { most };
            for (near, other, way) in [(down, up, 1), (up, down, -1)] {
                // Those right above and below leave only their own side.
                let last = if near & 0b010 != 0 { 0 } else { most };
                for far in (if way > 0 { 0 } else { 1 })..=last {
                    let mut left = left;
                    let mut right = right;
                    if near & 0b001 != 0 {
                        left = left.max(far - 1);
                    }
                    if near & 0b100 != 0 {
                        right = right.min(1 - far);
                    }
                    if other & 0b001 != 0 {
                        left = left.max(-1 - far);
                    }
                    if other & 0b100 != 0 {
                        right = right.min(1 + far);
                    }
                    if left > right {
                        break;
                    }
                    fill(far * way, left, right);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        bleed::{Ring, RingPixel},
        near::nearest,
    };

    #[test]
    fn it_is_the_same_as_looking_at_all() {
        let (wide, high) = (90_usize, 70_usize);
        // Lines in all directions, blocks and single pixels.
        let is_there = |x: usize, y: usize| {
            x * 3 / 7 + 4 == y || x + y == 110 || y == 60 && x < 50 || x == 80 && y > 8 || (x / 4 + y / 3) % 17 == 0 && x < 40 || x * 31 % 97 + y * 57 % 89 == 12
        };
        let mut pixels = Vec::new();
        (0..high).for_each(|y| (0..wide).filter(|&x| is_there(x, y)).for_each(|x| pixels.push(RingPixel { x: x as u32, y: y as u32 })));
        for reach in [1, 5, 13] {
            let ring = Ring::new(pixels.clone(), high);
            for rows in [0..high, 20..41] {
                let mut found = Vec::new();
                nearest(&mut found, &ring, wide, rows.clone(), reach);
                for (i, found) in found.into_iter().enumerate() {
                    let (x, y) = (i % wide, rows.start + i / wide);
                    let off = |p: &RingPixel| (x.abs_diff(p.x as usize), y.abs_diff(p.y as usize));
                    let near = pixels.iter().enumerate().filter(|(_, p)| off(p).0 <= reach && off(p).1 <= reach);
                    let near = near.map(|(number, p)| ((off(p).0.pow(2) + off(p).1.pow(2)) as u32, number as u32));
                    assert_eq!(found, near.min().unwrap_or((u32::MAX, 0)), "{reach}: {x} {y}");
                }
            }
        }
    }
}
