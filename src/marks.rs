//! Finds registration marks in artwork that arrives as one flat picture.
//!
//! They are rings with a cross in them and solid boxes, in the rich black of the
//! sheet template, standing on their own close to the edge of the sheet.

use rayon::prelude::*;

use crate::sheet::{Pixel, Sheet};

/// All in pixels at 300 dpi.
const EDGE: usize = 450;
const SMALLEST: usize = 35;
const LARGEST: usize = 150;

pub fn set_apart(sheet: &mut Sheet) {
    let (w, h) = (sheet.width, sheet.height);
    let black_near_the_edge = |(y, row): (usize, &[Pixel])| -> Vec<usize> {
        let middle = if y >= EDGE && y + EDGE < h { EDGE..w.saturating_sub(EDGE) } else { 0..0 };
        let near = (0..w).filter(|x| !middle.contains(x));
        near.filter(|&x| is_template_black(row[x])).map(|x| y * w + x).collect()
    };
    let found = sheet.pixels.par_chunks(w).enumerate().flat_map_iter(black_near_the_edge);
    let found: Vec<usize> = found.collect();
    let mut seen = vec![false; w * h];
    for start in found {
        if seen[start] || !is_template_black(sheet.pixels[start]) {
            continue;
        }
        if let Some(mark) = shape_at(sheet, &mut seen, start) {
            for at in mark {
                sheet.marks.push((at, sheet.pixels[at]));
                sheet.pixels[at] = [0; 5];
            }
        }
    }
}

fn is_template_black([c, m, y, k, opacity]: Pixel) -> bool {
    // Also the lighter IHT BLACK of the mask, 30 % of each under full black.
    let (least, most) = (c.min(m).min(y), c.max(m).max(y));
    opacity > 200 && k > 235 && (least >= 120 || least >= 60 && most - least < 40) && most <= 190
}

/// Everything joined to a pixel, if that looks like a mark.
fn shape_at(sheet: &Sheet, seen: &mut [bool], start: usize) -> Option<Vec<usize>> {
    let (w, h) = (sheet.width, sheet.height);
    let mut found = vec![start];
    seen[start] = true;
    let (mut left, mut right, mut top, mut bottom) = (w, 0, h, 0);
    let mut black = 0;
    let mut next = 0;
    while let Some(&at) = found.get(next) {
        next += 1;
        let (x, y) = (at % w, at / w);
        (left, right) = (left.min(x), right.max(x));
        (top, bottom) = (top.min(y), bottom.max(y));
        if right - left > LARGEST || bottom - top > LARGEST {
            return None;
        }
        black += usize::from(is_template_black(sheet.pixels[at]));
        for ny in y.saturating_sub(1)..=(y + 1).min(h - 1) {
            for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                let near = ny * w + nx;
                if !seen[near] && sheet.pixels[near][4] > 0 {
                    seen[near] = true;
                    found.push(near);
                }
            }
        }
    }
    let (wide, high) = (right - left + 1, bottom - top + 1);
    let mut filled = vec![false; wide * high];
    for &at in &found {
        filled[(at / w - top) * wide + at % w - left] = true;
    }
    // A ring with a cross looks the same in a mirror, both ways. The smoothed
    // edge may differ a little.
    let mirrored = (0..filled.len())
        .filter(|&i| {
            let (x, y) = (i % wide, i / wide);
            filled[i] && filled[y * wide + wide - 1 - x] && filled[(high - 1 - y) * wide + x]
        })
        .count();
    let even = mirrored * 100 > found.len() * 80;
    let cross = even
        && wide.abs_diff(high) <= 4
        && found.len() * 5 < wide * high * 3
        && black * 2 > found.len();
    let solid = black * 100 > wide * high * 93;
    (wide.min(high) >= SMALLEST && (cross || solid)).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_is_told_apart_from_artwork() {
        let mut sheet = Sheet::new(1500, 1500);
        let black: Pixel = [153, 153, 153, 255, 255];
        let mut mark = 0;
        for y in 0..62_usize {
            for x in 0..62_usize {
                let far = (x as f32 - 30.5).hypot(y as f32 - 30.5);
                if (27.0..31.0).contains(&far) || (far < 31.0 && (x.abs_diff(30) < 2 || y.abs_diff(30) < 2)) {
                    sheet.pixels[(100 + y) * 1500 + 60 + x] = black; // a mark
                    sheet.pixels[(700 + y) * 1500 + 700 + x] = black; // same shape inside the artwork
                    mark += 1;
                }
                sheet.pixels[(100 + y) * 1500 + 300 + x] = black; // a box
                if x <= y {
                    sheet.pixels[(100 + y) * 1500 + 500 + x] = black; // artwork of another shape
                }
            }
        }
        set_apart(&mut sheet);
        assert_eq!(sheet.marks.len(), mark + 62 * 62);
        assert_eq!(sheet.pixels[(100 + 30) * 1500 + 90], [0; 5]);
        assert_eq!(sheet.pixels[(100 + 30) * 1500 + 330], [0; 5]);
        assert_eq!(sheet.pixels[(100 + 30) * 1500 + 510], black);
        assert_eq!(sheet.pixels[(700 + 30) * 1500 + 730], black);
    }
}
