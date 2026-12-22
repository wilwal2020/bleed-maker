//! Turns an image with few colours into shapes, one set for each colour.
//!
//! The colours lie on top of each other like paper: every colour carries on a
//! little underneath the ones above it. Each visible edge then belongs to one
//! shape only, so no gaps or stray colours can show between them.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

use rayon::prelude::*;
use tiny_skia::{FillRule, PathBuilder, Transform};

use crate::{
    colours::{Colours, EMPTY, Image, Lab},
    even::ByNumber,
    image_file,
    preview::{Look, screen},
    sheet::{DPI, Pixel, Sheet, paint_over},
    trace::{Point, Segment, Shape, trace_enlarged},
};

/// How far colours carry on underneath others, in pixels.
const UNDER: usize = 2;
/// Colours closer than this have no real edge between them, only shading.
const SHADING: f32 = 0.1;

pub type Ink = [u8; 4];

/// Where a colour is taken out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clear {
    Keep,
    /// Only where it surrounds the artwork.
    Outside,
    Everywhere,
}

/// What was chosen for an image. Colours are known by their main fine colour,
/// so that choices stay when the number of colours changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Choices {
    /// Number of colours, or nothing for the suggested number.
    pub count: Option<usize>,
    /// Details smaller than this many millimetres are left out.
    pub smallest: f32,
    /// Width of the printed image in millimetres.
    pub width: f32,
    /// Bleed in millimetres.
    pub bleed: f32,
    pub clear: HashMap<u8, Clear>,
    pub inks: HashMap<u8, Ink>,
    /// Colours joined by hand. The first goes into the second.
    pub joined: Vec<(u8, u8)>,
    /// Places in the image, from 0 to 1, where see-through was switched over.
    pub switched: Vec<[f32; 2]>,
}

/// Widest or highest a sheet can be, in millimetres.
const LARGEST: f32 = 1200.0;

impl Choices {
    /// What to start with, at the size the image has on paper.
    pub fn new(source: &Source, bleed: f32) -> Self {
        Self {
            count: None,
            smallest: 0.3,
            width: (source.size.0 as f32 * 25.4 / source.dpi as f32).clamp(5.0, Self::widest(source)),
            bleed,
            clear: HashMap::new(),
            inks: HashMap::new(),
            joined: Vec::new(),
            switched: Vec::new(),
        }
    }

    /// The widest this image can be, so that it doesn't get too high either.
    pub fn widest(source: &Source) -> f32 {
        let (w, h) = source.size;
        (LARGEST * (w as f32 / h as f32).min(1.0)).max(5.0)
    }
}

#[derive(Clone, Debug)]
pub struct Swatch {
    pub main: u8,
    pub ink: Ink,
    pub clear: Clear,
    /// Share of the image, from 0 to 1.
    pub share: f32,
}

pub struct Layer {
    pub ink: Ink,
    pub shapes: Vec<Shape>,
}

/// The finished artwork, in sheet pixels.
pub struct Drawing {
    pub width: usize,
    pub height: usize,
    /// Where the image starts on the sheet, when it was made larger for bleed.
    pub margin: f64,
    /// Sheet pixels per image pixel.
    pub scale: f64,
    pub swatches: Vec<Swatch>,
    /// From the bottom to the top, with bleed.
    pub layers: Vec<Layer>,
    /// The outline of the artwork without bleed.
    pub mask: Vec<Shape>,
    /// The bleed it was made with, in millimetres.
    pub bleed: f32,
    /// The places that were switched over, without the ones that undid another.
    pub switched: Vec<[f32; 2]>,
}

/// Left, top, right and bottom of everything in these shapes, in whole pixels.
pub fn bounds<'a>(shapes: impl Iterator<Item = &'a Shape>) -> Option<[usize; 4]> {
    let mut whole = PathBuilder::new();
    for shape in shapes {
        if let Some(path) = path(std::slice::from_ref(shape)) {
            whole.push_path(&path);
        }
    }
    let around = whole.finish()?.compute_tight_bounds()?;
    let [left, top] = [around.left(), around.top()].map(|v| v.floor().max(0.0) as usize);
    let [right, bottom] = [around.right(), around.bottom()].map(|v| v.ceil().max(0.0) as usize);
    (right > left && bottom > top).then_some([left, top, right, bottom])
}

/// The same shapes on a page that starts here instead of in its corner.
pub fn shifted(shapes: &[Shape], [left, top]: [usize; 2]) -> Vec<Shape> {
    let to = |[x, y]: Point| [x - left as f64, y - top as f64];
    shapes.iter().map(|shape| moved(shape.clone(), to)).collect()
}

impl Drawing {
    /// Everything there is on the page.
    pub fn area(&self) -> [usize; 4] {
        let shapes = self.layers.iter().flat_map(|layer| &layer.shapes).chain(&self.mask);
        let [left, top, right, bottom] = bounds(shapes).unwrap_or([0, 0, self.width, self.height]);
        [left, top, right.min(self.width).max(left + 1), bottom.min(self.height).max(top + 1)]
    }

    /// Only this part of the page.
    pub fn cropped(&self, [left, top, right, bottom]: [usize; 4]) -> Self {
        let shapes = |shapes: &[Shape]| shifted(shapes, [left, top]);
        Self {
            width: right - left,
            height: bottom - top,
            margin: self.margin,
            scale: self.scale,
            swatches: self.swatches.clone(),
            layers: self.layers.iter().map(|layer| Layer { ink: layer.ink, shapes: shapes(&layer.shapes) }).collect(),
            mask: shapes(&self.mask),
            bleed: self.bleed,
            switched: self.switched.clone(),
        }
    }
}

pub struct Source {
    pub image: Image,
    /// Size of the image in the file. Small images are enlarged.
    pub size: (usize, usize),
    /// Pixels per inch on paper.
    dpi: f64,
    colours: Colours,
    /// The fine colour of most of the image's border, if there is one.
    background: Option<u8>,
}

impl Source {
    fn new(image: Image, size: (usize, usize), dpi: f64) -> Self {
        let colours = Colours::new(&image);
        let (w, h) = (image.width, image.height);
        let border = (0..w).flat_map(|x| [x, (h - 1) * w + x]).chain((0..h).flat_map(|y| [y * w, y * w + w - 1]));
        let mut counts = [0_usize; 256];
        border.for_each(|at| counts[colours.own[at] as usize] += 1);
        let most = (0..256).max_by_key(|&i| counts[i]).unwrap_or(0);
        let background = (most != EMPTY as usize && counts[most] > w + h).then_some(most as u8);
        Self { image, size, dpi, colours, background }
    }

    pub fn suggested(&self) -> usize {
        self.colours.suggested
    }

    /// Most colours that can be told apart.
    pub fn most(&self) -> usize {
        self.colours.fine.len()
    }

    /// The colours for these choices, the most common one first, and the place
    /// in that list for every fine colour.
    fn palette(&self, choices: &Choices) -> (Vec<Swatch>, Vec<Lab>, [u8; 256]) {
        let mut sets = self.colours.sets(choices.count.unwrap_or(self.suggested()));
        for &(from, to) in &choices.joined {
            let place = |sets: &[u64], fine: u8| sets.iter().position(|set| set >> fine & 1 == 1);
            if let (Some(a), Some(b)) = (place(&sets, from), place(&sets, to))
                && a != b
            {
                sets[b] |= sets[a];
                sets.remove(a);
            }
        }
        let all: f32 = self.colours.fine.iter().map(|f| f.1).sum();
        let mut found: Vec<(u64, Lab, f32)> = sets
            .into_iter()
            .map(|set| {
                let (lab, total) = self.colours.average(set);
                (set, lab, total / all)
            })
            .collect();
        found.sort_by(|a, b| b.2.total_cmp(&a.2));

        let mut place = [EMPTY; 256];
        let mut swatches = Vec::new();
        for (i, &(set, lab, share)) in found.iter().enumerate() {
            let members = || (0..self.colours.fine.len()).filter(|f| set >> f & 1 == 1);
            members().for_each(|fine| place[fine] = i as u8);
            let size = |&f: &usize| self.colours.fine[f].1;
            let main = members().max_by(|a, b| size(a).total_cmp(&size(b))).unwrap_or(0) as u8;
            // An image of only one colour isn't a background.
            let around = found.len() > 1 && self.background.is_some_and(|b| set >> b & 1 == 1);
            let usual = if around { Clear::Outside } else { Clear::Keep };
            swatches.push(Swatch {
                main,
                ink: choices.inks.get(&main).copied().unwrap_or_else(|| ink_for(lab)),
                clear: choices.clear.get(&main).copied().unwrap_or(usual),
                share,
            });
        }
        (swatches, found.into_iter().map(|f| f.1).collect(), place)
    }

    pub fn draw(&self, choices: &Choices) -> Drawing {
        let (w, h) = (self.image.width, self.image.height);
        let (swatches, labs, place) = self.palette(choices);
        let scale = f64::from(choices.width) / 25.4 * DPI / w as f64;
        let pixels = |mm: f32| (f64::from(mm) / 25.4 * DPI / scale) as f32;

        // Simplify the colours, and take out what should be see-through.
        let mut colours: Vec<u8> = self.colours.own.par_iter().map(|&fine| place[fine as usize]).collect();
        let smallest = (pixels(choices.smallest).powi(2) as usize).max(2);
        let (changed, areas) = clean(&mut colours, w, &labs, smallest);
        let (gone, switched) = areas.see_through(&swatches, &choices.switched);
        let kept = areas.painted(|area| if gone[area] { EMPTY } else { areas.list[area].colour });
        let others: Vec<u8> = self.colours.other.par_iter().map(|&fine| place[fine as usize]).collect();
        let share = |at: usize| {
            let same = others[at] == colours[at] || changed[at];
            if same { 255 } else { self.colours.share[at] }
        };

        // Room around the image for bleed that would otherwise fall outside.
        let bleed = pixels(choices.bleed);
        let edge = bleed.ceil() as usize + 2;
        let (wide, high) = (w + 2 * edge, h + 2 * edge);
        let mut large = Flat::new(wide, high, w as f64 / self.size.0.max(1) as f64);
        let rows = (large.colours.par_chunks_mut(wide), large.other.par_chunks_mut(wide), large.share.par_chunks_mut(wide));
        rows.into_par_iter().skip(edge).take(h).enumerate().for_each(|(y, (own, other, much))| {
            own[edge..edge + w].copy_from_slice(&kept[y * w..][..w]);
            for x in 0..w {
                let from = y * w + x;
                let part = share(from);
                if part < 255 {
                    let found = across(&colours, &kept, w, from, others[from]);
                    if found != UNKNOWN {
                        (other[x + edge], much[x + edge]) = (found, part);
                    }
                }
            }
        });
        large.find_shading(|at| {
            let (x, y) = (at % wide, at / wide);
            let inside = x >= edge && y >= edge && x < w + edge && y < h + edge;
            let fine = if inside { self.colours.own[(y - edge) * w + x - edge] } else { EMPTY };
            (fine != EMPTY).then(|| self.colours.fine[fine as usize].0)
        });

        let outline = trace_enlarged(wide, high, large.times, |at| large.value(at, large.colours[at] != EMPTY, |c| c != EMPTY));
        large.add_bleed(bleed);
        let layers = large.layers(swatches.len());

        // The page only grows if the bleed needs it.
        let close = |[x, y]: Point| {
            let (x, y, far) = (x - edge as f64, y - edge as f64, f64::from(bleed));
            x < far || y < far || x > w as f64 - far || y > h as f64 - far
        };
        let grow = bleed > 0.0 && outline.iter().flat_map(points).any(close);
        let margin = if grow { (f64::from(choices.bleed) / 25.4 * DPI).ceil() } else { 0.0 };
        let move_in = |shapes: Vec<Shape>| -> Vec<Shape> {
            let to = |[x, y]: Point| [(x - edge as f64) * scale + margin, (y - edge as f64) * scale + margin];
            shapes.into_iter().map(|shape| moved(shape, to)).collect()
        };
        let size = |pixels: usize| (pixels as f64 * scale + 2.0 * margin).round().max(1.0) as usize;
        Drawing {
            width: size(w),
            height: size(h),
            margin,
            scale,
            layers: layers
                .into_iter()
                .enumerate()
                .filter(|(_, shapes)| !shapes.is_empty())
                .map(|(i, shapes)| Layer { ink: swatches[i].ink, shapes: move_in(shapes) })
                .collect(),
            swatches,
            mask: move_in(outline),
            bleed: choices.bleed,
            switched,
        }
    }
}

// --------------------------------------------------------------------- colour

/// Ink for a colour on screen, converted the way Photoshop does with the FOGRA39
/// print profile. 17 steps of red, green and blue.
static INKS: &[u8] = include_bytes!("../assets/inks.bin");
/// The usual rich black.
const BLACK: Ink = [191, 173, 171, 230];

pub fn ink_for(lab: Lab) -> Ink {
    let off_white = (1.0 - lab[0]).hypot(lab[1]).hypot(lab[2]);
    if off_white < 0.025 {
        return [0; 4];
    }
    if lab[0] < 0.24 && lab[1].hypot(lab[2]) < 0.02 {
        return BLACK;
    }
    ink_from_rgb(to_rgb(lab))
}

/// Ink for red, green and blue from 0 to 1.
pub fn ink_from_rgb(rgb: [f32; 3]) -> Ink {
    let spot = rgb.map(|v| v * 16.0);
    let first = spot.map(|v| (v as usize).min(15));
    let mut ink = [0.0_f32; 4];
    for corner in 0..8 {
        let (mut weight, mut at) = (1.0, 0);
        for i in 0..3 {
            let step = corner >> i & 1;
            let part = spot[i] - first[i] as f32;
            weight *= if step == 1 { part } else { 1.0 - part };
            at = at * 17 + first[i] + step;
        }
        for (ink, &v) in ink.iter_mut().zip(&INKS[at * 4..]) {
            *ink += weight * f32::from(v);
        }
    }
    ink.map(|v| (v + 0.5) as u8)
}

/// Red, green and blue from 0 to 1.
pub fn to_rgb([l, a, b]: Lab) -> [f32; 3] {
    let x = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let y = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let z = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        4.076_741_7 * x - 3.307_711_6 * y + 0.230_969_94 * z,
        -1.268_438 * x + 2.609_757_4 * y - 0.341_319_38 * z,
        -0.004_196_086_3 * x - 0.703_418_6 * y + 1.707_614_7 * z,
    ]
    .map(|v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
    })
}

// ---------------------------------------------------------------------- areas

/// Pixels beside each other in a row that have one colour.
#[derive(Clone, Copy)]
struct Run {
    start: u32,
    end: u32,
    area: u32,
}

impl Run {
    /// How many pixels of another row's run are right above or below this one.
    fn shared(&self, other: &Run) -> usize {
        self.end.min(other.end).saturating_sub(self.start.max(other.start)) as usize
    }
}

/// Every stretch of one colour, numbered.
struct Areas {
    w: usize,
    /// Row by row, and where each row starts in that.
    runs: Vec<Run>,
    rows: Vec<usize>,
    list: Vec<Area>,
}

struct Area {
    colour: u8,
    size: usize,
    /// Reaches the border of the image.
    border: bool,
}

/// The four pixels beside one.
fn beside(at: usize, w: usize, count: usize) -> impl Iterator<Item = usize> {
    let x = at % w;
    [(x > 0).then(|| at - 1), (x + 1 < w).then_some(at + 1), at.checked_sub(w), Some(at + w).filter(|&i| i < count)]
        .into_iter()
        .flatten()
}

fn top(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        parent[i as usize] = parent[parent[i as usize] as usize];
        i = parent[i as usize];
    }
    i
}

impl Areas {
    fn new(colours: &[u8], w: usize) -> Self {
        let found: Vec<Vec<Run>> = colours
            .par_chunks(w)
            .map(|row| {
                let mut runs = Vec::new();
                let mut start = 0;
                for same in row.chunk_by(|a, b| a == b) {
                    let end = start + same.len() as u32;
                    runs.push(Run { start, end, area: 0 });
                    start = end;
                }
                runs
            })
            .collect();
        let mut rows = Vec::with_capacity(found.len() + 1);
        rows.push(0);
        found.iter().for_each(|row| rows.push(rows[rows.len() - 1] + row.len()));
        let mut areas = Self { w, runs: found.concat(), rows, list: Vec::new() };
        drop(found);

        // Those above each other with the same colour belong together, under the first of them.
        let colour = |y: usize, run: &Run| colours[y * w + run.start as usize];
        let mut parent: Vec<u32> = (0..areas.runs.len() as u32).collect();
        for y in 1..areas.height() {
            areas.each_above(y, |i, above| {
                if colour(y, &areas.runs[i]) == colour(y - 1, &areas.runs[above]) {
                    let (a, b) = (top(&mut parent, i as u32), top(&mut parent, above as u32));
                    parent[a.max(b) as usize] = a.min(b);
                }
            });
        }
        let h = areas.height();
        for y in 0..h {
            for i in areas.rows[y]..areas.rows[y + 1] {
                let first = top(&mut parent, i as u32) as usize;
                // The first run of an area always comes before the others.
                if first == i {
                    areas.runs[i].area = areas.list.len() as u32;
                    areas.list.push(Area { colour: colour(y, &areas.runs[i]), size: 0, border: false });
                } else {
                    areas.runs[i].area = areas.runs[first].area;
                }
                let run = areas.runs[i];
                let area = &mut areas.list[run.area as usize];
                area.size += (run.end - run.start) as usize;
                area.border |= run.start == 0 || y == 0 || run.end as usize == w || y + 1 == h;
            }
        }
        areas
    }

    fn height(&self) -> usize {
        self.rows.len() - 1
    }

    fn row(&self, y: usize) -> &[Run] {
        &self.runs[self.rows[y]..self.rows[y + 1]]
    }

    /// Calls `each` with every run in a row and every one that it lies against in the row above.
    fn each_above(&self, y: usize, mut each: impl FnMut(usize, usize)) {
        let (mut above, last) = (self.rows[y - 1], self.rows[y]);
        for i in self.rows[y]..self.rows[y + 1] {
            let run = self.runs[i];
            while self.runs[above].end <= run.start {
                above += 1;
            }
            let mut next = above;
            while next < last && self.runs[next].start < run.end {
                each(i, next);
                next += 1;
            }
        }
    }

    /// The runs of a row that a run of a row beside it lies against.
    fn against(&self, y: usize, run: Run) -> impl Iterator<Item = &Run> {
        let row = self.row(y);
        let first = row.partition_point(|other| other.end <= run.start);
        row[first..].iter().take_while(move |other| other.start < run.end)
    }

    /// Which area is at this pixel.
    fn at(&self, x: usize, y: usize) -> usize {
        let row = self.row(y);
        row[row.partition_point(|run| run.end as usize <= x)].area as usize
    }

    /// Something for every pixel that only depends on its area.
    fn painted<T: Copy + Default + Send>(&self, with: impl Fn(usize) -> T + Sync) -> Vec<T> {
        let mut out = vec![T::default(); self.w * self.height()];
        out.par_chunks_mut(self.w).enumerate().for_each(|(y, out)| {
            for run in self.row(y) {
                out[run.start as usize..run.end as usize].fill(with(run.area as usize));
            }
        });
        out
    }

    /// Which areas have room for a block of three by three pixels.
    fn solid(&self) -> Vec<bool> {
        let blocks = |y: usize| {
            let has_block = move |run: &&Run| {
                let same = |y: usize| self.against(y, **run).filter(|other| other.area == run.area);
                run.end - run.start >= 3
                    && same(y - 1).any(|above| {
                        same(y + 1).any(|below| run.start.max(above.start).max(below.start) + 3 <= run.end.min(above.end).min(below.end))
                    })
            };
            let mut found: Vec<u32> = self.row(y).iter().filter(has_block).map(|run| run.area).collect();
            found.dedup();
            found
        };
        let found: Vec<u32> = (1..self.height().max(2) - 1).into_par_iter().flat_map_iter(blocks).collect();
        let mut solid = vec![false; self.list.len()];
        found.into_iter().for_each(|area| solid[area as usize] = true);
        solid
    }

    /// For each area, the areas that lie against it.
    fn neighbours(&self) -> Vec<Vec<u32>> {
        const ROWS: usize = 32;
        let mut found: Vec<(u32, u32)> = (0..self.height().div_ceil(ROWS))
            .into_par_iter()
            .flat_map_iter(|band| {
                let mut found: Vec<(u32, u32)> = Vec::new();
                let mut add = |a: u32, b: u32| {
                    let pair = (a.min(b), a.max(b));
                    if a != b && found.last() != Some(&pair) {
                        found.push(pair);
                    }
                };
                for y in band * ROWS..((band + 1) * ROWS).min(self.height()) {
                    self.row(y).windows(2).for_each(|pair| add(pair[0].area, pair[1].area));
                    if y > 0 {
                        self.each_above(y, |i, above| add(self.runs[i].area, self.runs[above].area));
                    }
                }
                found.sort_unstable();
                found.dedup();
                found
            })
            .collect();
        found.par_sort_unstable();
        found.dedup();
        let mut near = vec![Vec::new(); self.list.len()];
        for (a, b) in found {
            near[a as usize].push(b);
            near[b as usize].push(a);
        }
        near
    }

    /// Which areas are taken out, and the places that were switched over without
    /// the ones that undid another.
    fn see_through(&self, swatches: &[Swatch], switched: &[[f32; 2]]) -> (Vec<bool>, Vec<[f32; 2]>) {
        let clear = |area: &Area| match area.colour {
            EMPTY => Clear::Outside,
            colour => swatches[colour as usize].clear,
        };
        let near = self.neighbours();
        // Start at the border and go on through everything that can go.
        let mut gone: Vec<bool> = self.list.iter().map(|a| a.border && clear(a) != Clear::Keep).collect();
        let mut todo: Vec<usize> = (0..gone.len()).filter(|&i| gone[i]).collect();
        while let Some(area) = todo.pop() {
            for next in near[area].iter().map(|&i| i as usize) {
                if !gone[next] && clear(&self.list[next]) != Clear::Keep {
                    gone[next] = true;
                    todo.push(next);
                }
            }
        }
        for (gone, area) in gone.iter_mut().zip(&self.list) {
            *gone |= clear(area) == Clear::Everywhere || area.colour == EMPTY;
        }
        let mut kept: Vec<(usize, [f32; 2])> = Vec::new();
        for &[x, y] in switched {
            let place = |v: f32, size: usize| ((v * size as f32) as usize).min(size - 1);
            let area = self.at(place(x, self.w), place(y, self.height()));
            if self.list[area].colour != EMPTY {
                gone[area] = !gone[area];
                match kept.iter().position(|(other, _)| *other == area) {
                    Some(same) => drop(kept.remove(same)),
                    None => kept.push((area, [x, y])),
                }
            }
        }
        (gone, kept.into_iter().map(|(_, place)| place).collect())
    }
}

/// Removes specks, and thin lines of a mixed colour between two others. Gives
/// the pixels that changed, and the areas there are then.
fn clean(colours: &mut [u8], w: usize, labs: &[Lab], smallest: usize) -> (Vec<bool>, Areas) {
    let mut changed = vec![false; colours.len()];
    for _ in 0..2 {
        let areas = Areas::new(colours, w);
        let h = areas.height();
        let mut remove: Vec<bool> = areas.list.iter().map(|a| a.size < smallest).collect();
        // Which colours lie around the thin areas, and along how many pixels.
        let solid = areas.solid();
        let looked_at = |area: usize| !remove[area] && !solid[area] && areas.list[area].colour != EMPTY;
        let colour = |run: &Run| areas.list[run.area as usize].colour;
        let mut around: ByNumber<u64, usize> = (0..h)
            .into_par_iter()
            .fold(ByNumber::default, |mut around, y| {
                let row = areas.row(y);
                for (i, run) in row.iter().enumerate().filter(|(_, run)| looked_at(run.area as usize)) {
                    let mut add = |other: &Run, count: usize| {
                        if colour(other) != colour(run) {
                            *around.entry(u64::from(run.area) << 8 | u64::from(colour(other))).or_default() += count;
                        }
                    };
                    let sides = [i.checked_sub(1).map(|i| &row[i]), row.get(i + 1)];
                    sides.into_iter().flatten().for_each(|other| add(other, 1));
                    for y in [y.checked_sub(1), Some(y + 1).filter(|&y| y < h)].into_iter().flatten() {
                        areas.against(y, *run).for_each(|other| add(other, run.shared(other)));
                    }
                }
                around
            })
            .reduce(ByNumber::default, |mut a, b| {
                b.into_iter().for_each(|(key, count)| *a.entry(key).or_default() += count);
                a
            });
        let mut near: Vec<(u32, std::cmp::Reverse<usize>, u8)> =
            around.drain().map(|(key, count)| ((key >> 8) as u32, std::cmp::Reverse(count), key as u8)).collect();
        near.par_sort_unstable();
        for near in near.chunk_by(|a, b| a.0 == b.0) {
            if let [(number, _, a), (_, std::cmp::Reverse(count), b), ..] = *near
                && a != EMPTY
                && b != EMPTY
                && count * 5 > near.iter().map(|n| n.1.0).sum::<usize>()
                && is_mix(labs[areas.list[number as usize].colour as usize], labs[a as usize], labs[b as usize])
            {
                remove[number as usize] = true;
            }
        }
        if !remove.contains(&true) || !remove.contains(&false) {
            return (changed, areas);
        }
        // Let the colours around them grow in from all sides.
        let mut missing: Vec<bool> = areas.painted(|area| remove[area]);
        let beside_missing = |y: usize| {
            let missing = &missing;
            let row = |y: usize| &missing[y * w..][..w];
            let (here, above, below) = (row(y), row(y.saturating_sub(1)), row((y + 1).min(h - 1)));
            (0..w)
                .filter(move |&x| !here[x] && (above[x] || below[x] || x > 0 && here[x - 1] || x + 1 < w && here[x + 1]))
                .map(move |x| y * w + x)
        };
        let mut todo: VecDeque<usize> = (0..h).into_par_iter().flat_map_iter(beside_missing).collect::<Vec<_>>().into();
        while let Some(at) = todo.pop_front() {
            for next in beside(at, w, colours.len()) {
                if missing[next] {
                    missing[next] = false;
                    changed[next] |= colours[next] != colours[at];
                    colours[next] = colours[at];
                    todo.push_back(next);
                }
            }
        }
    }
    (changed, Areas::new(colours, w))
}

/// Whether a colour lies between two others, like on a blurry edge.
fn is_mix(colour: Lab, a: Lab, b: Lab) -> bool {
    let dot = |a: Lab, b: Lab| (0..3).map(|i| a[i] * b[i]).sum::<f32>();
    let minus = |a: Lab, b: Lab| -> Lab { std::array::from_fn(|i| a[i] - b[i]) };
    let whole = minus(b, a);
    let length = dot(whole, whole);
    if length < 0.01 {
        return false;
    }
    let part = dot(minus(colour, a), whole) / length;
    let off = minus(colour, std::array::from_fn(|i| a[i] + whole[i] * part));
    (0.1..0.9).contains(&part) && dot(off, off).sqrt() < 0.06 + 0.1 * length.sqrt()
}

// --------------------------------------------------------------------- shapes

/// For edge pixels where the colour on the other side can't be found.
const UNKNOWN: u8 = 254;

/// What has become of the colour across the edge: `other` in the image, which
/// may be see-through now.
fn across(colours: &[u8], kept: &[u8], w: usize, at: usize, other: u8) -> u8 {
    let (x, y, h) = ((at % w) as isize, (at / w) as isize, colours.len() / w);
    let mut best = (isize::MAX, UNKNOWN);
    for dy in -2..=2 {
        for dx in -2..=2 {
            let (x, y) = (x + dx, y + dy);
            if x < 0 || y < 0 || x >= w as isize || y >= h as isize {
                continue;
            }
            let near = y as usize * w + x as usize;
            if colours[near] == other && dx * dx + dy * dy < best.0 {
                best = (dx * dx + dy * dy, kept[near]);
            }
        }
    }
    best.1
}

/// The colour of every pixel, with room around it.
struct Flat {
    w: usize,
    h: usize,
    /// Place in the list of colours, or `EMPTY`.
    colours: Vec<u8>,
    /// What is on the other side of the edge, and how much of the pixel isn't.
    other: Vec<u8>,
    share: Vec<u8>,
    /// Next to a colour it flows into without a real edge.
    shading: Vec<bool>,
    /// How many times larger the image was made than it is in the file.
    times: f64,
}

impl Flat {
    fn new(w: usize, h: usize, times: f64) -> Self {
        let count = w * h;
        Self {
            w,
            h,
            times,
            colours: vec![EMPTY; count],
            other: vec![UNKNOWN; count],
            share: vec![255; count],
            shading: vec![false; count],
        }
    }

    fn find_shading(&mut self, real: impl Fn(usize) -> Option<Lab> + Sync) {
        let (w, colours, share) = (self.w, &self.colours, &self.share);
        self.shading.par_iter_mut().enumerate().for_each(|(at, shading)| {
            if colours[at] == EMPTY || share[at] < 255 {
                return;
            }
            *shading = beside(at, w, colours.len()).any(|next| {
                let edge = colours[next] != colours[at] && colours[next] != EMPTY && share[next] == 255;
                edge && match (real(at), real(next)) {
                    (Some(a), Some(b)) => (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>() < SHADING * SHADING,
                    _ => false,
                }
            });
        });
    }

    /// How much of a pixel is in a shape, from 0 to 255. Which side of the
    /// middle that is on only depends on whether the pixel itself is in.
    fn value(&self, at: usize, inside: bool, has: impl Fn(u8) -> bool) -> u8 {
        let share = self.share[at];
        let mixed = share < 255 && has(self.other[at]) != inside;
        match (inside, mixed) {
            (true, true) => share.max(128),
            (true, false) => 255,
            (false, true) => (255 - share).min(127),
            (false, false) => 0,
        }
    }

    /// Carries the colours outwards.
    fn add_bleed(&mut self, width: f32) {
        // Without bleed nothing is asked for it.
        let nearest = if width > 0.5 { nearest(&self.colours, self.w, self.h) } else { Vec::new() };
        let w = self.w;
        let old = self.colours.clone();
        (&mut self.colours, &mut self.other, &mut self.share).into_par_iter().enumerate().for_each(
            |(at, (colour, other, share))| {
                if old[at] != EMPTY {
                    // Edges against parts that are now filled are gone.
                    if *other == EMPTY && width > 0.5 {
                        (*other, *share) = (UNKNOWN, 255);
                    }
                    return;
                }
                if width <= 0.5 {
                    return;
                }
                (*other, *share) = (UNKNOWN, 255);
                let from = nearest[at] as usize;
                let (dx, dy) = ((at % w) as f32 - (from % w) as f32, (at / w) as f32 - (from / w) as f32);
                let cover = width + 1.0 - dx.hypot(dy);
                if old[from] == EMPTY || cover <= 0.0 {
                    return;
                }
                let cover = (cover.min(1.0) * 255.0) as u8;
                if cover >= 128 {
                    (*colour, *other, *share) = (old[from], EMPTY, cover);
                } else {
                    (*other, *share) = (old[from], 255 - cover);
                }
            },
        );
    }

    /// The shapes of each colour, the first at the bottom.
    fn layers(&self, count: usize) -> Vec<Vec<Shape>> {
        let areas = Areas::new(&self.colours, self.w);
        let near = areas.neighbours();
        (0..count)
            .into_par_iter()
            .map(|layer| self.layer(layer as u8, &areas, &fully_under(&areas, &near, layer)))
            .collect()
    }

    fn layer(&self, me: u8, areas: &Areas, under: &HashSet<u32>) -> Vec<Shape> {
        let w = self.w;
        let is_me = |run: &&Run| areas.list[run.area as usize].colour == me;
        // Only the part of the sheet that has this colour.
        let (mut left, mut top, mut right, mut bottom) = (usize::MAX, usize::MAX, 0, 0);
        for y in 0..self.h {
            for run in areas.row(y).iter().filter(is_me) {
                (left, right) = (left.min(run.start as usize), right.max(run.end as usize - 1));
                (top, bottom) = (top.min(y), y);
            }
        }
        if left == usize::MAX {
            return Vec::new();
        }
        let room = UNDER + 3;
        (left, top) = (left.saturating_sub(room), top.saturating_sub(room));
        (right, bottom) = ((right + room).min(w - 1), (bottom + room).min(self.h - 1));
        let (wide, high) = (right - left + 1, bottom - top + 1);

        let above = |colour: u8| colour > me && colour != EMPTY;
        let part = |from: usize, to: usize| from.clamp(left, right + 1) - left..to.clamp(left, right + 1) - left;
        let mut inside = vec![false; wide * high];
        inside.par_chunks_mut(wide).enumerate().for_each(|(row, inside)| {
            let y = top + row;
            // A bit underneath those above it, and all the way under some.
            for y in y.saturating_sub(UNDER).max(top)..=(y + UNDER).min(bottom) {
                for run in areas.row(y).iter().filter(is_me) {
                    inside[part((run.start as usize).saturating_sub(UNDER), run.end as usize + UNDER)].fill(true);
                }
            }
            for run in areas.row(y).iter().filter(|run| !is_me(run)) {
                if !above(areas.list[run.area as usize].colour) {
                    inside[part(run.start as usize, run.end as usize)].fill(false);
                } else if under.contains(&run.area) {
                    inside[part(run.start as usize, run.end as usize)].fill(true);
                }
            }
        });
        let value = |x: usize, y: usize| {
            let place = (top + y) * w + left + x;
            // Shading has no edge to follow, so round off its pixel steps.
            if self.shading[place] && !above(self.colours[place]) {
                let (mut count, mut all) = (0_u32, 0_u32);
                for y in y.saturating_sub(3)..(y + 4).min(high) {
                    for x in x.saturating_sub(3)..(x + 4).min(wide) {
                        count += u32::from(inside[y * wide + x]);
                        all += 1;
                    }
                }
                return (count * 255 / all) as u8;
            }
            self.value(place, inside[y * wide + x], |c| c == me || above(c))
        };
        let mut values = vec![0_u8; wide * high];
        values.par_chunks_mut(wide).enumerate().for_each(|(y, row)| row.iter_mut().enumerate().for_each(|(x, v)| *v = value(x, y)));
        let shapes = trace_enlarged(wide, high, self.times, |at| values[at]);
        shapes.into_iter().map(|shape| moved(shape, |[x, y]| [x + left as f64, y + top as f64])).collect()
    }
}

/// The areas of colours above this one that it surrounds completely. It can
/// simply carry on underneath those.
fn fully_under(areas: &Areas, near: &[Vec<u32>], layer: usize) -> HashSet<u32> {
    let above = |area: usize| areas.list[area].colour != EMPTY && areas.list[area].colour as usize > layer;
    let mut seen = vec![false; areas.list.len()];
    let mut found = HashSet::new();
    for start in (0..areas.list.len()).filter(|&area| above(area)) {
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        // Everything above this colour that hangs together.
        let (mut group, mut alone, mut next) = (vec![start as u32], true, 0);
        while let Some(&area) = group.get(next) {
            next += 1;
            alone &= !areas.list[area as usize].border;
            for &other in &near[area as usize] {
                if !above(other as usize) {
                    alone &= areas.list[other as usize].colour as usize == layer;
                } else if !std::mem::replace(&mut seen[other as usize], true) {
                    group.push(other);
                }
            }
        }
        if alone {
            found.extend(group);
        }
    }
    found
}

/// For every pixel, the closest one that isn't empty.
fn nearest(colours: &[u8], w: usize, h: usize) -> Vec<u32> {
    const NONE: u32 = u32::MAX;
    const ROWS: usize = 64;
    // First up and down, then sideways using those, in bands of rows. What is closest above
    // and below a band is found first.
    let band = |band: usize| band * ROWS..((band + 1) * ROWS).min(h);
    let bands = h.div_ceil(ROWS);
    let ends = |rows: std::ops::Range<usize>| {
        let (mut first, mut last) = (vec![NONE; w], vec![NONE; w]);
        for y in rows {
            for (x, _) in colours[y * w..][..w].iter().enumerate().filter(|(_, colour)| **colour != EMPTY) {
                first[x] = first[x].min(y as u32);
                last[x] = y as u32;
            }
        }
        (first, last)
    };
    let ends: Vec<(Vec<u32>, Vec<u32>)> = (0..bands).into_par_iter().map(|i| ends(band(i))).collect();
    let (mut above, mut below) = (vec![vec![NONE; w]], vec![vec![NONE; w]]);
    let or = |a: &[u32], b: &[u32]| a.iter().zip(b).map(|(&a, &b)| if a == NONE { b } else { a }).collect::<Vec<u32>>();
    for i in 1..bands {
        above.push(or(&ends[i - 1].1, &above[i - 1]));
        below.push(or(&ends[bands - i].0, &below[i - 1]));
    }
    below.reverse();
    drop(ends);

    let mut out = vec![0_u32; colours.len()];
    out.par_chunks_mut(ROWS * w).enumerate().for_each(|(i, out)| {
        let from = band(i).start;
        let colours = &colours[from * w..][..out.len()];
        let mut up_down = vec![NONE; out.len()];
        for at in 0..colours.len() {
            up_down[at] = match () {
                () if colours[at] != EMPTY => (from + at / w) as u32,
                () if at >= w => up_down[at - w],
                () => above[i][at],
            };
        }
        let mut below = below[i].clone();
        for row in (0..out.len() / w).rev() {
            let here = (from + row) as u32;
            for x in 0..w {
                let at = row * w + x;
                if colours[at] != EMPTY {
                    below[x] = here;
                }
                if below[x] != NONE && (up_down[at] == NONE || below[x] - here < here.abs_diff(up_down[at])) {
                    up_down[at] = below[x];
                }
            }
        }
        out.chunks_mut(w).zip(up_down.chunks(w)).enumerate().for_each(|(row, (out, rows))| sideways(out, rows, from + row));
    });
    return out;

    /// Finishes one row, from the closest row in each of its columns.
    fn sideways(out: &mut [u32], rows: &[u32], y: usize) {
        let w = out.len();
        // The columns whose nearest pixel wins somewhere, and from where.
        let mut winners: Vec<(usize, f32)> = Vec::new();
        let height = |x: usize| (rows[x] as f32 - y as f32).powi(2);
        for x in (0..w).filter(|&x| rows[x] != NONE) {
            loop {
                let Some(&(last, from)) = winners.last() else {
                    winners.push((x, f32::MIN));
                    break;
                };
                let (a, b) = (last as f32, x as f32);
                let meet = ((height(x) + b * b) - (height(last) + a * a)) / (2.0 * (b - a));
                if meet <= from {
                    winners.pop();
                } else {
                    winners.push((x, meet));
                    break;
                }
            }
        }
        let mut k = 0;
        for (x, out) in out.iter_mut().enumerate() {
            while k + 1 < winners.len() && winners[k + 1].1 < x as f32 {
                k += 1;
            }
            if let Some(&(column, _)) = winners.get(k) {
                *out = rows[column] * w as u32 + column as u32;
            }
        }
    }
}

fn moved(shape: Shape, to: impl Fn(Point) -> Point) -> Shape {
    Shape {
        start: to(shape.start),
        segments: shape
            .segments
            .into_iter()
            .map(|segment| match segment {
                Segment::Line(end) => Segment::Line(to(end)),
                Segment::Curve(a, b, end) => Segment::Curve(to(a), to(b), to(end)),
            })
            .collect(),
    }
}

/// The points where the pieces of a shape meet.
fn points(shape: &Shape) -> impl Iterator<Item = Point> {
    shape.segments.iter().map(|segment| match *segment {
        Segment::Line(to) | Segment::Curve(_, _, to) => to,
    })
}

// -------------------------------------------------------------------- drawing

/// The path of a set of shapes, for drawing.
pub fn path(shapes: &[Shape]) -> Option<tiny_skia::Path> {
    let place = |[x, y]: Point| tiny_skia::Point::from_xy(x as f32, y as f32);
    let mut path = PathBuilder::new();
    for shape in shapes {
        let start = place(shape.start);
        path.move_to(start.x, start.y);
        for segment in &shape.segments {
            match *segment {
                Segment::Line(to) => path.line_to(place(to).x, place(to).y),
                Segment::Curve(a, b, to) => {
                    let (a, b, to) = (place(a), place(b), place(to));
                    path.cubic_to(a.x, a.y, b.x, b.y, to.x, to.y);
                }
            }
        }
        path.close();
    }
    path.finish()
}

impl Drawing {
    /// The artwork with bleed as pixels.
    pub fn to_sheet(&self) -> Sheet {
        const BAND: usize = 256;
        let mut sheet = Sheet::new(self.width, self.height);
        let paths: Vec<_> =
            self.layers.iter().filter_map(|l| Some((l.ink.map(f32::from), path(&l.shapes)?))).collect();
        sheet.pixels.par_chunks_mut(BAND * self.width).enumerate().for_each(|(band, pixels)| {
            let high = pixels.len() / self.width;
            let top = (band * BAND) as f32;
            let Some(mut cover) = tiny_skia::Mask::new(self.width as u32, high as u32) else { return };
            for (ink, path) in &paths {
                if path.bounds().bottom() < top || path.bounds().top() > top + high as f32 {
                    continue;
                }
                cover.clear();
                cover.fill_path(path, FillRule::EvenOdd, true, Transform::from_translate(0.0, -top));
                for (pixel, &cover) in pixels.iter_mut().zip(cover.data()) {
                    if cover > 0 {
                        paint_over(pixel, *ink, f32::from(cover) / 255.0);
                    }
                }
            }
        });
        sheet
    }
}

/// While zooming, the shapes are drawn at sizes that double up to this many
/// times.
const LARGER: usize = 6;

/// A drawing on screen, with sharp edges at any zoom level.
pub struct Drawn {
    pub drawing: Arc<Drawing>,
    layers: Vec<([u8; 4], Vec<tiny_skia::Path>)>,
    /// Leaves out the bleed.
    clip: Option<Vec<tiny_skia::Path>>,
    levels: usize,
    /// Left, top, right and bottom of everything on it, with its bleed.
    pub area: [usize; 4],
}

impl Drawn {
    pub fn new(drawing: Arc<Drawing>, with_bleed: bool) -> Self {
        let each = |shapes: &[Shape]| shapes.iter().filter_map(|shape| path(std::slice::from_ref(shape))).collect();
        let layers = drawing.layers.iter().map(|layer| {
            let [r, g, b] = screen(layer.ink).map(|v| (v + 0.5) as u8);
            ([r, g, b, 255], each(&layer.shapes))
        });
        let layers = layers.collect();
        let clip = (!with_bleed).then(|| each(&drawing.mask));
        let longest = drawing.width.max(drawing.height);
        let area = drawing.area();
        Self { layers, clip, area, levels: LARGER + (longest / 100).max(1).ilog2() as usize, drawing }
    }
}

impl Look for Drawn {
    fn size(&self) -> (usize, usize) {
        (self.drawing.width, self.drawing.height)
    }

    fn levels(&self) -> usize {
        self.levels
    }

    fn larger(&self) -> usize {
        LARGER
    }

    fn level_size(&self, level: usize) -> [usize; 2] {
        [self.drawing.width, self.drawing.height].map(|size| (size << LARGER).div_ceil(1 << level))
    }

    fn part(&self, level: usize, from: [usize; 2], size: [usize; 2]) -> Vec<u8> {
        self.draw((1 << LARGER) as f32 / (1 << level) as f32, from, size)
    }

    fn any_size(&self) -> bool {
        true
    }

    fn exact(&self, zoom: f32, from: [usize; 2], size: [usize; 2]) -> Vec<u8> {
        // Twice as large and then halved, as that gives smoother edges.
        let [wide, high] = size;
        let large = self.draw(zoom * 2.0, from.map(|v| v * 2), size.map(|v| v * 2));
        let (large, _) = large.as_chunks::<4>();
        let mut out = Vec::with_capacity(wide * high * 4);
        for y in 0..high {
            let (a, b) = (&large[y * 4 * wide..][..wide * 2], &large[(y * 2 + 1) * 2 * wide..][..wide * 2]);
            for (a, b) in a.chunks_exact(2).zip(b.chunks_exact(2)) {
                let sum = |i: usize| [a[0], a[1], b[0], b[1]].iter().map(|p| u16::from(p[i])).sum::<u16>();
                out.extend((0..4).map(|i| ((sum(i) + 2) / 4) as u8));
            }
        }
        out
    }
}

impl Drawn {
    /// Part of the shapes, at this many pixels per sheet pixel.
    fn draw(&self, scale: f32, [left, top]: [usize; 2], size: [usize; 2]) -> Vec<u8> {
        let place = Transform::from_scale(scale, scale).post_translate(-(left as f32), -(top as f32));
        // Only what touches this square, as one path.
        let part = |shapes: &[tiny_skia::Path]| {
            let mut path = PathBuilder::new();
            let near = |from: f32, to: f32, start: usize, size: usize| {
                to * scale >= start as f32 - 1.0 && from * scale <= (start + size) as f32 + 1.0
            };
            for shape in shapes {
                let edges = shape.bounds();
                if near(edges.left(), edges.right(), left, size[0]) && near(edges.top(), edges.bottom(), top, size[1]) {
                    path.push_path(shape);
                }
            }
            path.finish()
        };
        let empty = || vec![0; size[0] * size[1] * 4];
        let Some(mut picture) = tiny_skia::Pixmap::new(size[0] as u32, size[1] as u32) else { return empty() };
        let clip = match &self.clip {
            None => None,
            Some(shapes) => {
                let mask = tiny_skia::Mask::new(size[0] as u32, size[1] as u32);
                let (Some(mut mask), Some(path)) = (mask, part(shapes)) else { return empty() };
                mask.fill_path(&path, FillRule::EvenOdd, true, place);
                Some(mask)
            }
        };
        for ([r, g, b, opacity], shapes) in &self.layers {
            if let Some(path) = part(shapes) {
                let mut paint = tiny_skia::Paint::default();
                paint.set_color_rgba8(*r, *g, *b, *opacity);
                picture.fill_path(&path, &paint, FillRule::EvenOdd, place, clip.as_ref());
            }
        }
        picture.take()
    }
}

// -------------------------------------------------------------------- opening

/// Opens an image file.
pub fn open_image(file: &std::path::Path) -> Result<Source, String> {
    let image = image_file::open(file)?;
    let dpi = image.dpi;
    Ok(prepare(image.to_screen(), dpi))
}

/// Takes the artwork from a print sheet.
pub fn from_sheet(sheet: &Sheet) -> Source {
    let shown = |&[c, m, y, k, opacity]: &Pixel| {
        let [r, g, b] = screen([c, m, y, k]).map(|v| (v + 0.5) as u8);
        [r, g, b, opacity]
    };
    let pixels: Vec<[u8; 4]> = sheet.pixels.par_iter().map(shown).collect();
    let picture = image::RgbaImage::from_raw(sheet.width as u32, sheet.height as u32, pixels.into_flattened());
    prepare(picture.expect("there are as many pixels as there should be"), DPI)
}

/// Small images are enlarged up to three times, as long as the longest side
/// stays below this. That gives smoother shapes.
const ENOUGH: u32 = 1600;
/// Images with more pixels than this are made smaller, to keep up with the
/// controls. The shapes are just as smooth.
const PLENTY: f64 = 8e6;

pub fn prepare(mut picture: image::RgbaImage, dpi: f64) -> Source {
    let (w, h) = picture.dimensions();
    let times = (ENOUGH / w.max(h).max(1)).clamp(1, 3);
    let smaller = (PLENTY / (f64::from(w) * f64::from(h))).sqrt();
    if times > 1 {
        picture = image_file::resize(picture, (w * times, h * times), false);
    } else if smaller < 1.0 {
        let part = |size: u32| ((f64::from(size) * smaller).round() as u32).max(1);
        picture = image_file::resize(picture, (part(w), part(h)), false);
    }
    let (width, height) = (picture.width() as usize, picture.height() as usize);
    let pixels = picture.as_raw().as_chunks().0.to_vec();
    Source::new(Image { width, height, pixels }, (w as usize, h as usize), dpi)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Set VECTOR_IN (separated by |), VECTOR_OUT, VECTOR_COUNT, VECTOR_BLEED
    /// and VECTOR_MM to look at real images.
    #[test]
    #[ignore = "needs real images"]
    fn real_drawings() {
        let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<f32>().ok());
        for file in std::env::var("VECTOR_IN").unwrap().split('|') {
            let start = std::time::Instant::now();
            let source = open_image(std::path::Path::new(file)).unwrap();
            let opened = start.elapsed();
            let mut choices = Choices::new(&source, number("VECTOR_BLEED").unwrap_or(0.6));
            choices.width = number("VECTOR_MM").unwrap_or(choices.width);
            choices.count = number("VECTOR_COUNT").map(|c| c as usize);
            let drawing = source.draw(&choices);
            let drawn = start.elapsed() - opened;
            let sheet = drawing.to_sheet();
            let pixels_took = start.elapsed() - opened - drawn;
            let count: usize = drawing.layers.iter().flat_map(|l| &l.shapes).map(|s| s.segments.len()).sum();
            println!(
                "{file}: open {opened:.0?}, draw {drawn:.0?}, pixels {pixels_took:.0?}; {}x{} margin {}, {count} segments",
                drawing.width, drawing.height, drawing.margin
            );
            for swatch in &drawing.swatches {
                println!("   {swatch:?}");
            }
            let pixels: Vec<u8> = sheet
                .pixels
                .iter()
                .flat_map(|p| {
                    let part = f32::from(p[4]) / 255.0;
                    let front = crate::preview::screen([p[0], p[1], p[2], p[3]]);
                    let back = [0.0, 160.0, 255.0];
                    std::array::from_fn::<u8, 3, _>(|i| (front[i] * part + back[i] * (1.0 - part)) as u8)
                })
                .collect();
            let name = std::path::Path::new(file).file_stem().unwrap().to_string_lossy().into_owned();
            let to = format!("{}/{name}.png", std::env::var("VECTOR_OUT").unwrap());
            let (w, h) = (sheet.width as u32, sheet.height as u32);
            image::save_buffer(to, &pixels, w, h, image::ColorType::Rgb8).unwrap();
        }
    }

    #[test]
    fn shapes_stay_sharp_at_any_zoom() {
        // A square and a disc, large enough to need clipping when zoomed in.
        let picture = image::RgbaImage::from_fn(1700, 1700, |x, y| {
            let disc = (x as f32 - 1000.0).hypot(y as f32 - 900.0) < 500.0;
            image::Rgba(if disc { [200, 30, 30, 255] } else { [0; 4] })
        });
        let source = prepare(picture, DPI);
        let drawn = Drawn::new(Arc::new(source.draw(&Choices::new(&source, 0.6))), false);
        for zoom in [0.37_f32, 1.0, 5.3, 64.0] {
            // Around the rightmost point, where the edge goes straight down.
            let middle = [1500.5 * zoom, 900.0 * zoom].map(|v| v as usize);
            let from = middle.map(|v| v - 60);
            let pixels = drawn.exact(zoom, from, [120, 120]);
            let opacity: Vec<u8> = pixels[60 * 120 * 4..][..120 * 4].iter().skip(3).step_by(4).copied().collect();
            assert!(opacity[0] == 255 && opacity[119] == 0, "{zoom}: {opacity:?}");
            // However far in, the edge is never wider than two pixels.
            let mixed = opacity.iter().filter(|v| (1..255).contains(*v)).count();
            assert!(mixed <= 2, "{zoom}: {opacity:?}");
            let edge = (from[0] as f32 + opacity.iter().map(|&v| f32::from(v) / 255.0).sum::<f32>()) / zoom;
            assert!((edge - 1500.0).abs() < 0.6 + 1.0 / zoom, "{zoom}: {edge}");
        }
    }

    #[test]
    fn small_pictures_keep_square_corners() {
        // A box with edges between pixels, in a picture small enough to be enlarged.
        let cover = |from: f32, to: f32, at: u32| (to.min(at as f32 + 1.0) - from.max(at as f32)).clamp(0.0, 1.0);
        let picture = image::RgbaImage::from_fn(150, 40, |x, y| {
            let part = cover(7.5, 142.5, x) * cover(7.4, 22.4, y);
            image::Rgba([0, 48, 73, (part * 255.0).round() as u8])
        });
        let source = prepare(picture, DPI);
        let drawing = source.draw(&Choices::new(&source, 0.0));
        let shapes = &drawing.layers[0].shapes;
        assert_eq!(shapes.len(), 1);
        let corners: Vec<Point> = points(&shapes[0]).map(|[x, y]| [x / drawing.scale / 3.0, y / drawing.scale / 3.0]).collect();
        assert!(shapes[0].segments.iter().all(|s| matches!(s, Segment::Line(_))), "{:?}", shapes[0].segments);
        assert_eq!(corners.len(), 4, "{corners:?}");
        for [x, y] in corners {
            let near = |v: f64, a: f64, b: f64| (v - a).abs() < 0.15 || (v - b).abs() < 0.15;
            assert!(near(x, 7.5, 142.5) && near(y, 7.4, 22.4), "{x} {y}");
        }
    }

    #[test]
    fn thin_lines_keep_square_ends() {
        // A bar four pixels thick, and a dot: the bar's ends are square, the dot round.
        let cover = |from: f32, to: f32, at: u32| (to.min(at as f32 + 1.0) - from.max(at as f32)).clamp(0.0, 1.0);
        let picture = image::RgbaImage::from_fn(1000, 40, |x, y| {
            let bar = cover(100.3, 400.3, x) * cover(10.4, 14.4, y);
            let dot = ((x as f32 + 0.5 - 600.0).hypot(y as f32 + 0.5 - 20.0) - 3.75 + 0.5).clamp(0.0, 1.0);
            image::Rgba([0, 0, 0, ((bar + 1.0 - dot).min(1.0) * 255.0).round() as u8])
        });
        let source = prepare(picture, DPI);
        let drawing = source.draw(&Choices::new(&source, 0.0));
        let mut shapes = drawing.layers[0].shapes.clone();
        shapes.sort_by(|a, b| a.start[0].total_cmp(&b.start[0]));
        let [bar, dot] = &shapes[..] else { panic!("{shapes:?}") };
        // Every corner is there, close to where it should be.
        let ends: Vec<Point> = points(bar).map(|p| p.map(|v| v / drawing.scale)).collect();
        for corner in [[100.3, 10.4], [100.3, 14.4], [400.3, 10.4], [400.3, 14.4]] {
            assert!(ends.iter().any(|&end| (end[0] - corner[0]).hypot(end[1] - corner[1]) < 0.6), "{corner:?} {:?}", bar.segments);
        }
        assert!(dot.segments.len() >= 4 && dot.segments.iter().all(|s| matches!(s, Segment::Curve(..))), "{:?}", dot.segments);
    }

    /// Set VECTOR_IN to see how long a window full of a real image takes.
    #[test]
    #[ignore = "needs real images"]
    fn real_zoom() {
        for file in std::env::var("VECTOR_IN").unwrap().split('|') {
            let source = open_image(std::path::Path::new(file)).unwrap();
            let drawn = Drawn::new(Arc::new(source.draw(&Choices::new(&source, 0.6))), false);
            for zoom in [0.5, 1.0, 1.7, 4.3, 11.0, 40.0] {
                let start = std::time::Instant::now();
                let size = [drawn.drawing.width, drawn.drawing.height].map(|v| (v as f32 * zoom) as usize);
                let from = size.map(|v| v.saturating_sub(1280) / 2);
                let tiles: Vec<[usize; 2]> = (0..20).map(|i| [from[0] + i % 5 * 256, from[1] + i / 5 * 256]).collect();
                tiles.par_iter().for_each(|&from| drop(drawn.exact(zoom, from, [256, 256])));
                let exact = start.elapsed();
                tiles.par_iter().for_each(|&from| drop(drawn.draw(zoom, from, [256, 256])));
                println!("{file} at {zoom}: exact {exact:.1?}, rough {:.1?}", start.elapsed() - exact);
            }
        }
    }
}
