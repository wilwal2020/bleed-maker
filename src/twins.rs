//! Finds logos that appear more than once on a sheet, also when they are turned, so
//! that they can be fixed together.

use crate::{logos::Logos, sheet::Sheet};

/// Each logo is looked at in squares of about this many pixels. Larger for a large
/// one, as there are never more than this many across.
const CELL: usize = 12;
const MOST: usize = 48;
/// How much the size may differ, in pixels. The edge can have been cut differently.
const SIZE: usize = 6;
/// Difference, from 0 to 255, from which a square is another one, and how many of
/// those there may be for each 1000.
const OTHER: f32 = 55.0;
const FEW: usize = 8;
/// How much all squares may differ on average.
const USUAL: f32 = 10.0;

/// Left, top, right and bottom.
type Area = [usize; 4];
/// Red, green, blue and opacity of every square, row after row.
type Cells = Vec<[f32; 4]>;

/// For each of these logos the first one that looks the same, which can be itself.
pub fn twins(sheet: &Sheet, logos: &Logos, all: &[usize]) -> Vec<usize> {
    let mut first: Vec<(usize, [usize; 2], Cells)> = Vec::new();
    let find = |&logo: &usize| {
        let area = tight(sheet, logos, logo);
        let size @ [wide, high] = [area[2] - area[0], area[3] - area[1]];
        let fits = |[w, h]: [usize; 2]| w.abs_diff(wide) <= SIZE && h.abs_diff(high) <= SIZE;
        for (twin, [w, h], cells) in &first {
            let grid = grid([*w, *h]);
            let upright = fits([*w, *h]).then(|| look(sheet, logos, logo, area, grid));
            let half_turned = |cells: &Cells| cells.iter().rev().copied().collect::<Cells>();
            if upright.is_some_and(|own| are_alike(cells, &own) || are_alike(cells, &half_turned(&own))) {
                return *twin;
            }
            let on_its_side = fits([*h, *w]).then(|| look(sheet, logos, logo, area, [grid[1], grid[0]]));
            if let Some(own) = on_its_side {
                let turned = quarter_turned(&own, grid[1]);
                if are_alike(cells, &turned) || are_alike(cells, &half_turned(&turned)) {
                    return *twin;
                }
            }
        }
        first.push((logo, size, look(sheet, logos, logo, area, grid(size))));
        logo
    };
    all.iter().map(find).collect()
}

/// Where the pixels of a logo really start and end.
fn tight(sheet: &Sheet, logos: &Logos, logo: usize) -> Area {
    let [left, top, right, bottom] = logos.area(logo);
    let is_there = |x: usize, y: usize| sheet.pixels[y * sheet.width + x][4] > 127 && logos.of(x, y) == Some(logo);
    let row = |y: &usize| (left..right).any(|x| is_there(x, *y));
    let (top, bottom) = ((top..bottom).find(row).unwrap_or(top), (top..bottom).rfind(row).map_or(bottom, |y| y + 1));
    let column = |x: &usize| (top..bottom).any(|y| is_there(*x, y));
    let (first, last) = ((left..right).find(column), (left..right).rfind(column));
    [first.unwrap_or(left), top, last.map_or(right, |x| x + 1), bottom]
}

/// How many squares there are across and down.
fn grid(size: [usize; 2]) -> [usize; 2] {
    let cell = CELL.max(size[0].max(size[1]).div_ceil(MOST));
    size.map(|v| (v / cell).max(1))
}

/// The average colour of each square.
fn look(sheet: &Sheet, logos: &Logos, logo: usize, [left, top, right, bottom]: Area, [across, down]: [usize; 2]) -> Cells {
    let (wide, high) = (right - left, bottom - top);
    // Not every pixel of a large logo.
    let step = (wide / across).min(high / down).div_ceil(CELL).max(1);
    let mut sums = vec![([0.0_f32; 4], 0.0_f32); across * down];
    for y in (0..high).step_by(step) {
        for x in (0..wide).step_by(step) {
            let (sum, count) = &mut sums[y * down / high * across + x * across / wide];
            *count += 1.0;
            let place = (left + x, top + y);
            if logos.of(place.0, place.1) == Some(logo) {
                let colour = sheet.visible(place.1 * sheet.width + place.0);
                (0..4).for_each(|i| sum[i] += f32::from(colour[i]));
            }
        }
    }
    sums.into_iter().map(|(sum, count)| sum.map(|v| v / count.max(1.0))).collect()
}

/// The squares of a logo after turning it a quarter, from this many across.
fn quarter_turned(cells: &Cells, across: usize) -> Cells {
    let down = cells.len() / across;
    (0..cells.len()).map(|at| cells[(down - 1 - at % down) * across + at / down]).collect()
}

fn are_alike(one: &Cells, other: &Cells) -> bool {
    let far = |(a, b): (&[f32; 4], &[f32; 4])| (0..4).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max);
    let (mut sum, mut others) = (0.0, 0);
    for far in one.iter().zip(other).map(far) {
        sum += far;
        others += usize::from(far > OTHER);
    }
    sum <= USUAL * one.len() as f32 && others * 1000 <= FEW * one.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_logo_is_found_again_also_when_it_is_turned() {
        // A sign with a bar, at four places, and one with a longer bar.
        let mut sheet = Sheet::new(1800, 900);
        let mut sign = |left: usize, top: usize, turn: usize, bar: usize| {
            for v in 0..200 {
                for u in 0..300 {
                    let (x, y) = match turn {
                        0 => (u, v),
                        1 => (199 - v, u),
                        2 => (299 - u, 199 - v),
                        _ => (v, 299 - u),
                    };
                    let inside = (20..20 + bar).contains(&u) && (30..70).contains(&v);
                    let ink = if inside { [0, 0, 0, 255, 255] } else { [0, 180, 20, 0, 255] };
                    sheet.pixels[(top + y) * 1800 + left + x] = ink;
                }
            }
        };
        // Not on the same place in the squares.
        sign(40, 40, 0, 120);
        sign(443, 45, 2, 120);
        sign(850, 50, 1, 120);
        sign(1150, 41, 3, 120);
        sign(43, 500, 0, 180);
        let logos = Logos::find(&sheet);
        let of = |x: usize, y: usize| logos.of(x, y).unwrap();
        let all = [of(50, 50), of(453, 55), of(860, 60), of(1160, 60), of(60, 510)];
        assert_eq!(twins(&sheet, &logos, &all), [all[0], all[0], all[0], all[0], all[4]]);
    }
}
