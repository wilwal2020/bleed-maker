//! Finds the separate logos on a sheet. Parts that lie close together, such as
//! the letters of a word, count as one logo.

use rayon::prelude::*;

use crate::sheet::Sheet;

/// The sheet is looked at in squares of this many pixels.
const CELL: usize = 8;
/// Parts closer than about twice this many squares belong together (2.7 mm).
const REACH: usize = 2;
/// The furthest apart two parts can be and still be one logo, counted in squares from one
/// to the other: 4 empty squares between them.
const FAR: usize = 2 * REACH + 1;
/// Parts up to this many squares across or down (15 mm) can be that far apart. Larger ones
/// less, down to squares that touch.
const SMALL: usize = 22;
/// A logo up to this many squares across or down (30 mm) that is far smaller than the one
/// beside it, like a ball or a star next to a word, goes with that one when it is less than
/// half its own size away and has the same colours at its edge.
const SATELLITE: usize = 45;
/// How many times larger the other logo has to be.
const MUCH_LARGER: usize = 3;
/// Parts whose edges differ less than this in colour (0 to 255 for each ink) look alike, such
/// as the letters of a word, and can get the same bleed.
const ALIKE: f32 = 40.0;
/// How many squares beside a logo still count as clicking on it.
const BESIDE: isize = 12;
/// Opacity from which something is there.
const SOLID: u8 = 200;

const NONE: u32 = u32::MAX;

pub struct Logos {
    wide: usize,
    high: usize,
    /// The logo at each square.
    cells: Vec<u32>,
    /// Left, top, right and bottom of each logo in sheet pixels.
    boxes: Vec<[usize; 4]>,
    /// Width and height of the sheet.
    size: [usize; 2],
}

impl Logos {
    /// The registration marks must not be on the sheet yet.
    pub fn find(sheet: &Sheet) -> Self {
        let (wide, high) = (sheet.width.div_ceil(CELL), sheet.height.div_ceil(CELL));
        let mut filled = vec![false; wide * high];
        filled.par_chunks_mut(wide).zip(sheet.pixels.par_chunks(sheet.width * CELL)).for_each(|(cells, rows)| {
            for row in rows.chunks(sheet.width) {
                for (cell, pixels) in cells.iter_mut().zip(row.chunks(CELL)) {
                    *cell |= pixels.iter().any(|p| p[4] >= SOLID);
                }
            }
        });

        let around = |x: usize, y: usize, reach: usize| {
            let columns = x.saturating_sub(reach)..=(x + reach).min(wide - 1);
            (y.saturating_sub(reach)..=(y + reach).min(high - 1))
                .flat_map(move |y| columns.clone().map(move |x| y * wide + x))
        };

        // The parts that touch, and the squares around each.
        let mut part = vec![NONE; wide * high];
        let mut areas: Vec<[usize; 4]> = Vec::new();
        let mut todo = Vec::new();
        for start in 0..filled.len() {
            if !filled[start] || part[start] != NONE {
                continue;
            }
            let number = areas.len() as u32;
            let mut edges = [usize::MAX, usize::MAX, 0, 0];
            part[start] = number;
            todo.push(start);
            while let Some(at) = todo.pop() {
                let (x, y) = (at % wide, at / wide);
                edges = [edges[0].min(x), edges[1].min(y), edges[2].max(x + 1), edges[3].max(y + 1)];
                for near in around(x, y, 1) {
                    if filled[near] && part[near] == NONE {
                        part[near] = number;
                        todo.push(near);
                    }
                }
            }
            areas.push(edges);
        }

        // The colour along the edge of each part.
        let is_edge = |x: usize, y: usize| around(x, y, 1).any(|near| !filled[near]);
        let mut sums = vec![([0.0_f64; 4], 0.0_f64); areas.len()];
        for at in 0..filled.len() {
            let (x, y) = (at % wide, at / wide);
            if part[at] == NONE || !is_edge(x, y) {
                continue;
            }
            let (sum, count) = &mut sums[part[at] as usize];
            for row in y * CELL..((y + 1) * CELL).min(sheet.height) {
                let from = row * sheet.width + x * CELL;
                for pixel in &sheet.pixels[from..from + CELL.min(sheet.width - x * CELL)] {
                    if pixel[4] >= SOLID {
                        sum.iter_mut().zip(&pixel[..4]).for_each(|(sum, &v)| *sum += f64::from(v));
                        *count += 1.0;
                    }
                }
            }
        }
        let edge_colours: Vec<[f32; 4]> = sums.iter().map(|(sum, count)| sum.map(|v| (v / count.max(1.0)) as f32)).collect();
        let alike = |a: u32, b: u32| {
            let (a, b) = (edge_colours[a as usize], edge_colours[b as usize]);
            a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum::<f32>().sqrt() < ALIKE
        };

        // Parts close together are one logo, like the letters of a word. How close depends on
        // the size of the smaller one: large pictures that are laid out near each other are
        // logos of their own unless they nearly touch, or look alike at their edges, like
        // large letters.
        let reach = |number: u32| {
            let [l, t, r, b] = areas[number as usize];
            let small = (r - l).min(b - t).max(1);
            (FAR * SMALL / small).clamp(1, FAR)
        };
        let mut joined: Vec<u32> = (0..areas.len() as u32).collect();
        fn root(joined: &mut [u32], mut at: u32) -> u32 {
            while joined[at as usize] != at {
                joined[at as usize] = joined[joined[at as usize] as usize];
                at = joined[at as usize];
            }
            at
        }
        for at in 0..filled.len() {
            let own = part[at];
            if own == NONE {
                continue;
            }
            let (x, y) = (at % wide, at / wide);
            // Only from the edge of a part.
            if around(x, y, 1).all(|near| filled[near]) {
                continue;
            }
            let reach = reach(own);
            for near in around(x, y, FAR) {
                let other = part[near];
                let far = (near % wide).abs_diff(x).max((near / wide).abs_diff(y));
                if other != NONE && other != own && (far <= reach || alike(own, other)) {
                    let (a, b) = (root(&mut joined, own), root(&mut joined, other));
                    if a != b {
                        joined[a.max(b) as usize] = a.min(b);
                    }
                }
            }
        }

        // A small piece right beside a much larger logo, like a ball beside a word, is part of it.
        let mut groups: Vec<[usize; 4]> = vec![[usize::MAX, usize::MAX, 0, 0]; areas.len()];
        for (number, edges) in areas.iter().enumerate() {
            let group = &mut groups[root(&mut joined, number as u32) as usize];
            *group = [group[0].min(edges[0]), group[1].min(edges[1]), group[2].max(edges[2]), group[3].max(edges[3])];
        }
        let size = |edges: &[usize; 4]| (edges[2] - edges[0], edges[3] - edges[1]);
        let small_ones: Vec<u32> = (0..areas.len() as u32)
            .filter(|&number| joined[number as usize] == number)
            .filter(|&number| {
                let (w, h) = size(&groups[number as usize]);
                w.max(h) <= SATELLITE
            })
            .collect();
        for small in small_ones {
            // It can have taken in a smaller one already.
            let small = root(&mut joined, small);
            let (w, h) = size(&groups[small as usize]);
            if w.max(h) > SATELLITE {
                continue;
            }
            let (largest, reach) = (w.max(h), (w.min(h) / 2).max(FAR));
            let [l, t, r, b] = groups[small as usize];
            let mut best: Option<(usize, u32)> = None;
            for y in t..b {
                for x in l..r {
                    let at = y * wide + x;
                    let own = part[at];
                    if own == NONE || root(&mut joined, own) != small || around(x, y, 1).all(|near| filled[near]) {
                        continue;
                    }
                    for near in around(x, y, reach) {
                        let other = part[near];
                        if other == NONE {
                            continue;
                        }
                        let other = root(&mut joined, other);
                        if other == small {
                            continue;
                        }
                        let (ow, oh) = size(&groups[other as usize]);
                        if ow.max(oh) < MUCH_LARGER * largest || !alike(own, part[near]) {
                            continue;
                        }
                        let far = (near % wide).abs_diff(x).max((near / wide).abs_diff(y));
                        if best.is_none_or(|(closest, _)| far < closest) {
                            best = Some((far, other));
                        }
                    }
                }
            }
            if let Some((_, other)) = best {
                let other = root(&mut joined, other);
                let (a, b) = (small.min(other), small.max(other));
                joined[b as usize] = a;
                let (g, h) = (groups[small as usize], groups[other as usize]);
                groups[a as usize] = [g[0].min(h[0]), g[1].min(h[1]), g[2].max(h[2]), g[3].max(h[3])];
            }
        }

        // Numbers in the order they are first met, row by row.
        let mut numbers = vec![NONE; areas.len()];
        let mut boxes: Vec<[usize; 4]> = Vec::new();
        let mut cells = vec![NONE; wide * high];
        for at in 0..filled.len() {
            if part[at] == NONE {
                continue;
            }
            let logo = root(&mut joined, part[at]) as usize;
            if numbers[logo] == NONE {
                numbers[logo] = boxes.len() as u32;
                boxes.push([usize::MAX, usize::MAX, 0, 0]);
            }
            let number = numbers[logo];
            cells[at] = number;
            let (x, y) = (at % wide, at / wide);
            let edges = &mut boxes[number as usize];
            *edges = [edges[0].min(x), edges[1].min(y), edges[2].max(x + 1), edges[3].max(y + 1)];
        }
        // The squares around each logo belong to it, those between two to the closest.
        let mut wave: Vec<usize> = (0..cells.len()).filter(|&at| cells[at] != NONE).collect();
        for _ in 0..REACH {
            let mut next = Vec::new();
            for &at in &wave {
                let number = cells[at];
                for near in around(at % wide, at / wide, 1) {
                    if cells[near] == NONE {
                        cells[near] = number;
                        next.push(near);
                    }
                }
            }
            wave = next;
        }
        let boxes = boxes
            .into_iter()
            .map(|edges| {
                let [left, top, right, bottom] = edges.map(|v| v * CELL);
                [left, top, right.min(sheet.width), bottom.min(sheet.height)]
            })
            .collect();
        Self { wide, high, cells, boxes, size: [sheet.width, sheet.height] }
    }

    /// The logo that a pixel of the artwork belongs to.
    pub fn of(&self, x: usize, y: usize) -> Option<usize> {
        let logo = *self.cells.get(y / CELL * self.wide + x / CELL)?;
        (logo != NONE).then_some(logo as usize)
    }

    /// Which pixels of a row belong to this logo, from `left` on.
    pub fn row_of(&self, logo: usize, left: usize, y: usize, row: &mut [bool]) {
        let cells = self.cells.get(y / CELL * self.wide..).unwrap_or_default();
        let mut from = 0;
        while from < row.len() {
            let to = ((left + from) / CELL * CELL + CELL - left).min(row.len());
            row[from..to].fill(cells.get((left + from) / CELL) == Some(&(logo as u32)));
            from = to;
        }
    }

    /// The logo at or right beside a place on the sheet.
    pub fn near(&self, x: f32, y: f32) -> Option<usize> {
        let (x, y) = ((x / CELL as f32).floor() as isize, (y / CELL as f32).floor() as isize);
        let mut best = (BESIDE * BESIDE + 1, NONE);
        for dy in -BESIDE..=BESIDE {
            for dx in -BESIDE..=BESIDE {
                let (x, y, far) = (x + dx, y + dy, dx * dx + dy * dy);
                if far < best.0 && x >= 0 && y >= 0 && x < self.wide as isize && y < self.high as isize {
                    let logo = self.cells[y as usize * self.wide + x as usize];
                    if logo != NONE {
                        best = (far, logo);
                    }
                }
            }
        }
        (best.1 != NONE).then_some(best.1 as usize)
    }

    /// Left, top, right and bottom in sheet pixels.
    pub fn area(&self, logo: usize) -> [usize; 4] {
        self.boxes[logo]
    }

    /// Width and height of the sheet they are on.
    pub fn sheet_size(&self) -> [usize; 2] {
        self.size
    }

    /// How many there are.
    pub fn count(&self) -> usize {
        self.boxes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_letters_are_one_logo() {
        let mut sheet = Sheet::new(600, 300);
        // Two letters 2 mm apart, and another logo 8 mm further on.
        for (from, to) in [(50, 120), (144, 200), (300, 400)] {
            for y in 100..180 {
                sheet.pixels[y * 600 + from..y * 600 + to].fill([0, 0, 0, 255, 255]);
            }
        }
        let logos = Logos::find(&sheet);
        assert_eq!(logos.count(), 2);
        assert_eq!((logos.of(60, 110), logos.of(190, 110), logos.of(350, 110)), (Some(0), Some(0), Some(1)));
        assert_eq!((logos.near(132.0, 90.0), logos.near(420.0, 110.0), logos.near(590.0, 290.0)), (Some(0), Some(1), None));
        let [left, top, right, bottom] = logos.area(0);
        assert!((40..=50).contains(&left) && (90..=100).contains(&top));
        assert!((200..=208).contains(&right) && (180..=188).contains(&bottom));
    }

    #[test]
    fn large_pictures_close_together_are_logos_of_their_own() {
        // Two pictures 5 cm high and in other colours, 2 mm apart, with a speck 2 mm beside one of them.
        let make = |second: [u8; 5]| {
            let mut sheet = Sheet::new(1600, 800);
            for (from, to, colour) in [(50, 700, [0, 0, 0, 255, 255]), (724, 1400, second), (1424, 1440, second)] {
                for y in 100..(if to == 1440 { 116 } else { 690 }) {
                    sheet.pixels[y * 1600 + from..y * 1600 + to].fill(colour);
                }
            }
            Logos::find(&sheet)
        };
        let logos = make([255, 0, 0, 0, 255]);
        assert_eq!(logos.count(), 2);
        assert_eq!((logos.of(100, 300), logos.of(800, 300), logos.of(1430, 110)), (Some(0), Some(1), Some(1)));
        // In the same colour, like large letters of a word, they are one.
        assert_eq!(make([0, 0, 0, 255, 255]).count(), 1);
    }

    #[test]
    fn a_small_ball_beside_a_large_logo_is_part_of_it() {
        let fill = |sheet: &mut Sheet, [left, top, right, bottom]: [usize; 4]| {
            let width = sheet.width;
            for y in top..bottom {
                sheet.pixels[y * width + left..y * width + right].fill([0, 0, 0, 255, 255]);
            }
        };
        // A logo 600 pixels across, and a ball of 160 that is 64 away from it.
        let mut sheet = Sheet::new(1200, 800);
        fill(&mut sheet, [40, 40, 640, 640]);
        fill(&mut sheet, [704, 480, 864, 640]);
        let logos = Logos::find(&sheet);
        assert_eq!(logos.count(), 1);
        // Two of the same size as far apart are logos of their own.
        let mut sheet = Sheet::new(1200, 800);
        fill(&mut sheet, [40, 480, 200, 640]);
        fill(&mut sheet, [264, 480, 424, 640]);
        assert_eq!(Logos::find(&sheet).count(), 2);
        // And so is a ball further away than half its size.
        let mut sheet = Sheet::new(1200, 800);
        fill(&mut sheet, [40, 40, 640, 640]);
        fill(&mut sheet, [760, 480, 920, 640]);
        assert_eq!(Logos::find(&sheet).count(), 2);
    }
}
