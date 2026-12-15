//! Finds the separate logos on a sheet. Parts that lie close together, such as
//! the letters of a word, count as one logo.

use rayon::prelude::*;

use crate::sheet::Sheet;

/// The sheet is looked at in squares of this many pixels.
const CELL: usize = 8;
/// Parts closer than about twice this many squares belong together (2.7 mm).
const REACH: usize = 2;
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

        // Grow everything, so that parts close together touch.
        let mut cells = vec![NONE; wide * high];
        const WAITING: u32 = NONE - 1;
        let around = |x: usize, y: usize, reach: usize| {
            let columns = x.saturating_sub(reach)..=(x + reach).min(wide - 1);
            (y.saturating_sub(reach)..=(y + reach).min(high - 1))
                .flat_map(move |y| columns.clone().map(move |x| y * wide + x))
        };
        for at in (0..filled.len()).filter(|&at| filled[at]) {
            around(at % wide, at / wide, REACH).for_each(|near| cells[near] = WAITING);
        }

        let mut boxes = Vec::new();
        let mut todo = Vec::new();
        for start in 0..cells.len() {
            if cells[start] != WAITING {
                continue;
            }
            let number = boxes.len() as u32;
            let mut edges = [usize::MAX, usize::MAX, 0, 0];
            cells[start] = number;
            todo.push(start);
            while let Some(at) = todo.pop() {
                let (x, y) = (at % wide, at / wide);
                if filled[at] {
                    edges = [edges[0].min(x), edges[1].min(y), edges[2].max(x + 1), edges[3].max(y + 1)];
                }
                for near in around(x, y, 1) {
                    if cells[near] == WAITING {
                        cells[near] = number;
                        todo.push(near);
                    }
                }
            }
            let [left, top, right, bottom] = edges.map(|v| v * CELL);
            boxes.push([left, top, right.min(sheet.width), bottom.min(sheet.height)]);
        }
        Self { wide, high, cells, boxes }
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
}
