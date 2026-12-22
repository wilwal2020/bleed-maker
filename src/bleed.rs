//! Adds bleed by carrying the colour of the artwork's own edge straight outwards.
//!
//! 1. Find the outermost ring of artwork pixels.
//! 2. Work out the edge colour at each of them by asking its neighbours *along*
//!    the edge. A thin outline agrees with its neighbours and wins, stray pixels
//!    don't. The ring itself is asked first, as an outline may be only one
//!    pixel wide. Where it keeps changing colour while a ring further in stays
//!    the same, it is leftovers from cutting the artwork out, and is skipped.
//! 3. Give every pixel in the bleed the colour of the nearest ring pixel.

use std::{
    collections::HashMap,
    io::{Read, Write},
};

use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use rayon::prelude::*;

use crate::{
    clean::clean,
    even::Field,
    inset::start_further_in,
    judge::{self, Bad},
    logos::Logos,
    near::{BAND, nearest},
    outline::{self, Solid},
    sheet::{Pixel, Sheet},
};

/// Opacity from which a pixel belongs to the artwork.
const SHAPE: u8 = 64;
/// Opacity from which a pixel outside the artwork still has a usable colour.
const FAINT: u8 = 40;
/// Specks with nothing this solid close by are dust, not artwork.
const SOLID: u8 = 200;
const DUST_REACH: isize = 2;
/// Ring pixels weaker than this are repainted in the edge colour.
const WEAK: u8 = 200;
/// How far along the edge to look for agreement, in pixels.
const ALONG: isize = 8;
/// Colour difference (all four inks added up) from which colours count as
/// unrelated, and up to which they are blended into one edge colour.
const UNRELATED: u32 = 100;
const ALIKE: u32 = 60;

/// The ring is skipped when, over a longer stretch of edge, less than this share
/// of it keeps its colour while a ring further in keeps it at least this much.
const DISAGREE: f32 = 0.5;
const AGREE: f32 = 0.7;
const STRETCH: isize = 24;
/// How many rings further in to try.
const INWARDS: usize = 3;

pub type Ink = [u8; 4];

#[derive(Clone, Copy)]
pub struct RingPixel {
    pub x: u32,
    pub y: u32,
}

/// Ring pixels that follow each other on a row, and how far below another one they are.
#[derive(Clone, Copy)]
struct Near {
    from: usize,
    to: usize,
    down: isize,
}

/// Ring pixels in reading order, with the start of each row.
pub struct Ring {
    pub pixels: Vec<RingPixel>,
    rows: Vec<usize>,
}

impl Ring {
    /// From these pixels, which are in reading order, on a sheet with this many rows.
    pub fn new(pixels: Vec<RingPixel>, high: usize) -> Self {
        let rows = (0..=high).map(|y| pixels.partition_point(|p| (p.y as usize) < y)).collect();
        Self { pixels, rows }
    }

    pub fn places(&self) -> impl Iterator<Item = (u32, u32)> {
        self.pixels.iter().map(|p| (p.x, p.y))
    }

    /// The number of the ring pixel at a place.
    pub fn number_at(&self, x: isize, y: isize) -> Option<usize> {
        let row = self.row(y);
        let at = row.start + self.pixels[row.clone()].partition_point(|p| (p.x as isize) < x);
        (at < row.end && self.pixels[at].x as isize == x).then_some(at)
    }

    /// The numbers of those on a row.
    pub fn row(&self, y: isize) -> std::ops::Range<usize> {
        if y < 0 || y as usize + 1 >= self.rows.len() {
            return 0..0;
        }
        self.rows[y as usize]..self.rows[y as usize + 1]
    }

    /// Calls `make` for every ring pixel, in order, with those that are up to `reach` pixels
    /// away from it. The last thing it gets is room to use again and again. Where that isn't
    /// wanted there is `other`.
    fn map_near<T: Send, R: Default>(
        &self,
        reach: isize,
        is_wanted: impl Fn(usize) -> bool + Sync,
        other: impl Fn(usize) -> T + Sync,
        make: impl Fn(usize, &[Near], &mut R) -> T + Sync,
    ) -> Vec<T> {
        struct Row {
            near: Near,
            end: usize,
            span: i32,
        }
        let spans: Vec<(isize, i32)> =
            (-reach..=reach).map(|dy| (dy, ((reach * reach - dy * dy) as f32).sqrt().floor() as i32)).collect();
        let rows: Vec<usize> = (0..self.rows.len().saturating_sub(1)).filter(|&y| self.rows[y] < self.rows[y + 1]).collect();
        let parts = rows.par_chunks(32).map_init(R::default, |room, rows| {
            let mut made = Vec::with_capacity(self.rows[rows[rows.len() - 1] + 1] - self.rows[rows[0]]);
            let (mut near, mut found) = (Vec::with_capacity(spans.len()), Vec::with_capacity(spans.len()));
            for &y in rows {
                near.clear();
                for &(down, span) in &spans {
                    let row = self.row(y as isize + down);
                    if !row.is_empty() {
                        near.push(Row { near: Near { from: row.start, to: row.start, down }, end: row.end, span });
                    }
                }
                for me in self.row(y as isize) {
                    if !is_wanted(me) {
                        made.push(other(me));
                        continue;
                    }
                    let x = self.pixels[me].x as i32;
                    found.clear();
                    // Along a row, what is near only moves to the right.
                    for Row { near, end, span } in &mut near {
                        let Near { mut from, mut to, down } = *near;
                        while from < *end && (self.pixels[from].x as i32) < x - *span {
                            from += 1;
                        }
                        to = to.max(from);
                        while to < *end && self.pixels[to].x as i32 <= x + *span {
                            to += 1;
                        }
                        *near = Near { from, to, down };
                        if from < to {
                            found.push(*near);
                        }
                    }
                    made.push(make(me, &found, room));
                }
            }
            made
        });
        parts.collect::<Vec<Vec<T>>>().into_iter().flatten().collect()
    }

    /// The colour that most of the edge around each ring pixel agrees on, where that is wanted.
    fn settle(&self, inks: &[Ink], is_wanted: impl Fn(usize) -> bool + Sync) -> Vec<Ink> {
        let weights = weights();
        self.map_near(ALONG, is_wanted, |me| inks[me], |me, near, colours: &mut Colourful| {
            let mine = inks[me];
            if near.iter().all(|near| inks[near.from..near.to].iter().all(|ink| *ink == mine)) {
                return mine;
            }
            let x = self.pixels[me].x as isize;
            colours.start(mine);
            for near in near {
                for i in near.from..near.to {
                    let dx = self.pixels[i].x as isize - x;
                    colours.add(inks[i], weights[(dx * dx + near.down * near.down) as usize]);
                }
            }
            colours.most_agreed()
        })
    }

    /// Whether at least this part of the edge around a ring pixel has the same colour as it.
    fn agrees(inks: &[Ink], me: usize, near: &[Near], least: f32) -> bool {
        let all: usize = near.iter().map(|near| near.to - near.from).sum();
        let is_enough = |same: usize| same as f32 / all as f32 >= least;
        let mut wanted = (least * all as f32) as usize;
        while !is_enough(wanted) {
            wanted += 1;
        }
        while wanted > 0 && is_enough(wanted - 1) {
            wanted -= 1;
        }
        // Until it is certain, whatever the rest is.
        let (mut same, mut left) = (0, all);
        for near in near {
            if same >= wanted || same + left < wanted {
                break;
            }
            same += count_alike(&inks[near.from..near.to], inks[me]);
            left -= near.to - near.from;
        }
        same >= wanted
    }
}

/// What to do differently for one logo.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Fix {
    pub logo: usize,
    /// How many pixels, from the edge inwards, to clean of odd colours.
    pub clean: usize,
    /// How many pixels further in than the edge the bleed starts.
    pub skip: usize,
    /// Evens out the bleed, from 0, a little, to 1, one colour.
    pub even: Option<f32>,
    /// An outline of one colour. The other two do nothing as long as it has that.
    pub solid: Option<Solid>,
    /// What tells apart the lassos on the logo, nothing for none. Only for knowing when
    /// it looks different: the lassos themselves are passed along by themselves.
    pub lasso: u64,
}

impl Fix {
    pub fn nothing(logo: usize) -> Self {
        Self { logo, clean: 0, skip: 0, even: None, solid: None, lasso: 0 }
    }
}

/// `width` is the bleed in pixels.
pub fn add_bleed(sheet: &mut Sheet, width: f32, logos: &Logos, fixes: &[Fix]) {
    extend(sheet, width, [0, 0], logos, fixes, None);
    paint_marks(sheet);
}

/// The logos whose bleed will have streaks in it, the worst first. The marks
/// must not be on the sheet.
pub fn find_bad(sheet: &Sheet, logos: &Logos) -> Vec<Bad> {
    let shape = find_shape(sheet);
    let ring = find_ring(sheet, &shape);
    let inks = edge_colours(sheet, &shape, &ring);
    let places: Vec<(u32, u32)> = ring.places().collect();
    // Those that stand out from the edge close by, and from more of the edge.
    let mut streaks: HashMap<usize, [Vec<([f32; 2], f32)>; 2]> = HashMap::new();
    for (how, found) in judge::streaks(sheet, &shape, &places, &inks).into_iter().enumerate() {
        for (i, odd) in found {
            let (x, y) = places[i];
            if let Some(logo) = logos.of(x as usize, y as usize) {
                streaks.entry(logo).or_default()[how].push(([x as f32, y as f32], odd));
            }
        }
    }
    let judged = streaks.into_par_iter().map(|(logo, streaks)| {
        let [close, far] = streaks.each_ref().map(|streaks| judge::worst(streaks));
        let (score, spot) = if far.0 > close.0 { far } else { close };
        let all: Vec<([f32; 2], f32)> = streaks.into_iter().flatten().collect();
        let mut spots = judge::worst_few(&all, 6);
        // The worst one first, as it was found.
        spots.retain(|s| (s[0] - spot[0]).hypot(s[1] - spot[1]) >= 1.0);
        spots.insert(0, spot);
        spots.truncate(6);
        Bad { logo, score, spot, area: logos.area(logo), spots }
    });
    let mut bad: Vec<Bad> = judged.collect();
    bad.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.logo.cmp(&b.logo)));
    bad
}

/// A part of a sheet to change.
pub struct Patch {
    pub left: usize,
    pub top: usize,
    pub width: usize,
    /// Empty where the sheet stays the same.
    pub pixels: Vec<Option<Pixel>>,
    /// The kind of colours, like that of the sheet.
    pub rgb: bool,
}

impl Patch {
    /// Only this much of the sheet, given as left, top, right and bottom, with
    /// nothing around the logo. Gives its left top corner too.
    pub fn cut_out(&self, area: [usize; 4]) -> ([usize; 2], Sheet) {
        let (left, top) = (area[0].max(self.left), area[1].max(self.top));
        let (right, bottom) = (self.left + self.width, self.top + self.pixels.len() / self.width);
        let mut sheet = Sheet::new(area[2].min(right) - left, area[3].min(bottom) - top);
        sheet.rgb = self.rgb;
        for (y, row) in sheet.pixels.chunks_mut(sheet.width).enumerate() {
            let from = (top - self.top + y) * self.width + left - self.left;
            for (pixel, own) in row.iter_mut().zip(&self.pixels[from..]) {
                *pixel = own.unwrap_or_default();
            }
        }
        ([left, top], sheet)
    }
}

/// How much of the sheet around a logo has any influence on its bleed.
pub const CONTEXT: usize = 80;

/// Makes the bleed of one logo again. `sheet` is the original with its marks
/// painted on, or a part of it that starts at `corner`.
pub fn change_bleed(sheet: &Sheet, corner: [usize; 2], width: f32, logos: &Logos, fix: Fix) -> Patch {
    let ([left, top], mut part) = cut(sheet, corner, logos.area(fix.logo), width.ceil() as usize + CONTEXT);
    lift_marks(&mut part);
    let own = extend(&mut part, width, [left, top], logos, &[fix], Some(fix.logo));
    paint_marks(&mut part);
    let pixels = part.pixels.iter().zip(own).map(|(&pixel, own)| own.then_some(pixel)).collect();
    Patch { left, top, width: part.width, pixels, rgb: part.rgb }
}

/// The colour that most of the edge of a logo has, as it looks on screen. `sheet` is the
/// same as for `change_bleed`.
pub fn outline_colour(sheet: &Sheet, corner: [usize; 2], logos: &Logos, logo: usize) -> [u8; 3] {
    let ([left, top], mut part) = cut(sheet, corner, logos.area(logo), CONTEXT);
    lift_marks(&mut part);
    let shape = find_shape(&part);
    let ring = find_ring(&part, &shape);
    let inks = edge_colours(&part, &shape, &ring);
    let is_own = |p: &RingPixel| logos.of(p.x as usize + left, p.y as usize + top) == Some(logo);
    let own: Vec<Ink> = ring.pixels.iter().zip(inks).filter(|(p, _)| is_own(p)).map(|(_, ink)| ink).collect();
    part.seen(outline::most_common(&own)).map(|v| v.round().clamp(0.0, 255.0) as u8)
}

/// The colour that most of the edge has in an area, counting only where `inside` says
/// so. Nothing if there is no edge there. Only the outer edge counts, unless there is
/// none: small holes and specks inside a logo can have more edge than the logo itself.
pub fn edge_colour_in(sheet: &Sheet, area: [usize; 4], inside: impl Fn(usize, usize) -> bool) -> Option<[u8; 3]> {
    let ([left, top], mut part) = cut(sheet, [0, 0], area, CONTEXT);
    lift_marks(&mut part);
    let shape = find_shape(&part);
    let outside = outside_of(&shape, part.width);
    // The shape without its holes, so that only its outer edge is there.
    let filled: Vec<bool> = outside.iter().map(|out| !out).collect();
    let colour_of = |shape: &[bool]| {
        let ring = find_ring(&part, shape);
        let inks = edge_colours(&part, shape, &ring);
        let own: Vec<Ink> = ring.pixels.iter().zip(inks).filter(|(p, _)| inside(p.x as usize + left, p.y as usize + top)).map(|(_, ink)| ink).collect();
        (!own.is_empty()).then(|| part.seen(outline::most_common(&own)).map(|v| v.round().clamp(0.0, 255.0) as u8))
    };
    colour_of(&filled).or_else(|| colour_of(&shape))
}

/// What is not in the shape and can be reached from the sides without crossing it: all
/// that is empty, but for holes.
pub fn outside_of(shape: &[bool], w: usize) -> Vec<bool> {
    let h = shape.len() / w.max(1);
    let mut outside = vec![false; shape.len()];
    let mut next: Vec<usize> = Vec::new();
    let reach = |at: usize, outside: &mut Vec<bool>, next: &mut Vec<usize>| {
        if !shape[at] && !outside[at] {
            outside[at] = true;
            next.push(at);
        }
    };
    for x in 0..w {
        reach(x, &mut outside, &mut next);
        reach((h - 1) * w + x, &mut outside, &mut next);
    }
    for y in 0..h {
        reach(y * w, &mut outside, &mut next);
        reach(y * w + w - 1, &mut outside, &mut next);
    }
    while let Some(at) = next.pop() {
        let (x, y) = (at % w, at / w);
        if x > 0 {
            reach(at - 1, &mut outside, &mut next);
        }
        if x + 1 < w {
            reach(at + 1, &mut outside, &mut next);
        }
        if y > 0 {
            reach(at - w, &mut outside, &mut next);
        }
        if y + 1 < h {
            reach(at + w, &mut outside, &mut next);
        }
    }
    outside
}

/// A copy of an area with this much room around it, and where it starts.
pub fn cut(sheet: &Sheet, corner: [usize; 2], area: [usize; 4], room: usize) -> ([usize; 2], Sheet) {
    let start = |i: usize| area[i].saturating_sub(room).max(corner[i]);
    let end = |i: usize, size: usize| (area[i + 2] + room).min(corner[i] + size);
    let (left, right) = (start(0) - corner[0], end(0, sheet.width) - corner[0]);
    let (top, bottom) = (start(1) - corner[1], end(1, sheet.height) - corner[1]);
    let mut part = sheet.part(right - left, bottom - top);
    part.pixels.par_chunks_mut(right - left).with_min_len(64).enumerate().for_each(|(y, row)| {
        row.copy_from_slice(&sheet.pixels[(top + y) * sheet.width + left..][..right - left]);
    });
    for (&(at, mark), &under) in sheet.marks.iter().zip(&sheet.under_marks) {
        let (x, y) = (at % sheet.width, at / sheet.width);
        if (left..right).contains(&x) && (top..bottom).contains(&y) {
            part.marks.push(((y - top) * part.width + x - left, mark));
            part.under_marks.push(under);
        }
    }
    ([left + corner[0], top + corner[1]], part)
}

/// The original of one logo, with all that has any influence on its bleed. Takes
/// little memory, so that the sheet it came from doesn't have to stay open.
pub struct Packed {
    corner: [usize; 2],
    size: [usize; 2],
    pixels: Vec<u8>,
    rgb: bool,
}

impl Packed {
    /// Good for bleed up to `widest` pixels.
    pub fn new(sheet: &Sheet, area: [usize; 4], widest: f32) -> Self {
        let (corner, part) = cut(sheet, [0, 0], area, widest.ceil() as usize + CONTEXT);
        let mut zip = ZlibEncoder::new(Vec::new(), Compression::fast());
        zip.write_all(part.pixels.as_flattened()).expect("memory can be written to");
        let mut pixels = zip.finish().expect("memory can be written to");
        pixels.shrink_to_fit();
        Self { corner, size: [part.width, part.height], pixels, rgb: part.rgb }
    }

    /// The part of the sheet, and where it starts.
    pub fn open(&self) -> ([usize; 2], Sheet) {
        let mut sheet = Sheet::new(self.size[0], self.size[1]);
        sheet.rgb = self.rgb;
        let read = ZlibDecoder::new(&self.pixels[..]).read_exact(sheet.pixels.as_flattened_mut());
        read.expect("it was packed here");
        (self.corner, sheet)
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.pixels.len()
    }
}

/// Puts the registration marks on top, at their own size.
pub fn paint_marks(sheet: &mut Sheet) {
    for &(at, mark) in &sheet.marks {
        sheet.under_marks.push(sheet.pixels[at]);
        let ink = [mark[0], mark[1], mark[2], mark[3]].map(f32::from);
        crate::sheet::paint_over(&mut sheet.pixels[at], ink, f32::from(mark[4]) / 255.0);
    }
}

/// Takes them off again. Goes backwards, as marks can overlap.
pub fn lift_marks(sheet: &mut Sheet) {
    for (&(at, _), under) in sheet.marks.iter().zip(std::mem::take(&mut sheet.under_marks)).rev() {
        sheet.pixels[at] = under;
    }
}

/// Adds the bleed to a part of a sheet that starts at `corner`. Tells which
/// pixels belong to the logo `of` and its bleed.
fn extend(
    sheet: &mut Sheet,
    width: f32,
    corner: [usize; 2],
    logos: &Logos,
    fixes: &[Fix],
    of: Option<usize>,
) -> Vec<bool> {
    let shape = find_shape(sheet);
    let ring = find_ring(sheet, &shape);
    let logo_of = |p: &RingPixel| logos.of(p.x as usize + corner[0], p.y as usize + corner[1]);
    for fix in fixes.iter().filter(|fix| fix.clean > 0 && fix.solid.is_none()) {
        let own = ring.pixels.iter().filter(|p| logo_of(p) == Some(fix.logo));
        let edge: Vec<(u32, u32)> = own.map(|p| (p.x, p.y)).collect();
        let changed = clean(sheet, &shape, &edge, corner, fix.clean);
        changed.into_iter().for_each(|(at, pixel)| sheet.pixels[at] = pixel);
    }

    let mut inks = edge_colours(sheet, &shape, &ring);
    for fix in fixes.iter().filter(|fix| fix.skip > 0 && fix.solid.is_none()) {
        let own: Vec<usize> = (0..inks.len()).filter(|&i| logo_of(&ring.pixels[i]) == Some(fix.logo)).collect();
        let changed = start_further_in(sheet, &shape, &ring, &own, &mut inks, fix.skip, (logos, fix.logo, corner));
        changed.into_iter().for_each(|(at, pixel)| sheet.pixels[at] = pixel);
    }
    for (logo, solid) in fixes.iter().filter_map(|fix| Some((fix.logo, fix.solid?))) {
        let own: Vec<usize> = (0..inks.len()).filter(|&i| logo_of(&ring.pixels[i]) == Some(logo)).collect();
        let ink = match solid.colour {
            Some(colour) => outline::ink_like(sheet, corner, logos, logo, colour),
            None => outline::most_common(&own.iter().map(|&i| inks[i]).collect::<Vec<_>>()),
        };
        own.iter().for_each(|&i| inks[i] = ink);
        let edge: Vec<(u32, u32)> = own.iter().map(|&i| (ring.pixels[i].x, ring.pixels[i].y)).collect();
        outline::paint(sheet, &shape, &edge, solid.choke, ink, |x, y| logos.of(x + corner[0], y + corner[1]) == Some(logo));
    }

    let fields: Vec<(usize, Field)> = fixes
        .iter()
        .filter(|fix| fix.solid.is_none())
        .filter_map(|fix| Some((fix.logo, fix.even?)))
        .map(|(logo, amount)| {
            let own = ring.pixels.iter().zip(&inks).filter(|(p, _)| logo_of(p) == Some(logo));
            let edge: Vec<(u32, u32, Ink)> =
                own.map(|(p, &ink)| (p.x + corner[0] as u32, p.y + corner[1] as u32, ink)).collect();
            (logo, Field::even(&edge, width, amount))
        })
        .collect();
    let colours = Colours { corner, inks: &inks, logo_of: &logo_of, fields: &fields, of };
    let mut own = spread(sheet, &shape, &ring, &colours, width);
    if of.is_some() {
        let wide = sheet.width;
        own.par_chunks_mut(wide).zip(shape.par_chunks(wide)).enumerate().for_each(|(y, (own, shape))| {
            for (x, own) in own.iter_mut().enumerate().filter(|(x, _)| shape[*x]) {
                *own = logos.of(x + corner[0], y + corner[1]) == of;
            }
        });
    }
    own
}

/// The colour to carry outwards from each ring pixel.
pub fn edge_colours(sheet: &Sheet, shape: &[bool], ring: &Ring) -> Vec<Ink> {
    colours_of(|at| sheet.pixels[at], shape, [sheet.width, sheet.height], ring)
}

/// The same for a sheet of this size with these pixels.
pub fn colours_of(pixel: impl Fn(usize) -> Pixel + Sync, shape: &[bool], size: [usize; 2], ring: &Ring) -> Vec<Ink> {
    let layers = layers_of::<{ INWARDS + 1 }>(&pixel, shape, size, ring);
    let outer = ring.settle(&layers[0], |_| true);
    // Where the outermost pixels keep changing colour, and where the others are needed for
    // that: all around there.
    let differs = ring.map_near(STRETCH, |_| true, |_| false, |i, near, _: &mut ()| !Ring::agrees(&outer, i, near, DISAGREE));
    let is_wanted = around(ring, &differs, size);
    let inner: Vec<Vec<Ink>> = if differs.contains(&true) {
        layers[1..].iter().map(|layer| ring.settle(layer, |i| is_wanted[i])).collect()
    } else {
        Vec::new()
    };
    let chosen: Vec<Ink> = ring.map_near(STRETCH, |i| differs[i], |i| outer[i], |i, near, _: &mut ()| {
        inner.iter().find(|layer| Ring::agrees(layer, i, near, AGREE)).map_or(outer[i], |layer| layer[i])
    });
    let settled = ring.settle(&chosen, |_| true);
    let strong: Vec<Ink> =
        ring.pixels.par_iter().zip(settled).map(|(p, ink)| strengthen(&pixel, size, p, ink)).collect();
    ring.settle(&strong, |_| true)
}

pub fn find_shape(sheet: &Sheet) -> Vec<bool> {
    let (w, h) = (sheet.width as isize, sheet.height as isize);
    let opacity = |x: isize, y: isize| sheet.pixels[(y * w + x) as usize][4];
    let mut shape = vec![false; sheet.pixels.len()];
    shape.par_chunks_mut(sheet.width).enumerate().for_each(|(y, row)| {
        let y = y as isize;
        for (x, inside) in row.iter_mut().enumerate() {
            let x = x as isize;
            let own = opacity(x, y);
            *inside = own >= SOLID
                || own >= SHAPE
                    && (-DUST_REACH..=DUST_REACH).any(|dy| {
                        (-DUST_REACH..=DUST_REACH).any(|dx| {
                            let (x, y) = (x + dx, y + dy);
                            x >= 0 && y >= 0 && x < w && y < h && opacity(x, y) >= SOLID
                        })
                    });
        }
    });
    shape
}

pub fn find_ring(sheet: &Sheet, shape: &[bool]) -> Ring {
    ring_of(shape, sheet.width)
}

/// The outermost pixels of a shape with rows of this many.
pub fn ring_of(shape: &[bool], w: usize) -> Ring {
    let h = shape.len() / w;
    let row = |y: usize| &shape[y * w..][..w];
    let rows: Vec<Vec<RingPixel>> = (0..h)
        .into_par_iter()
        .map(|y| {
            // What is off the sheet doesn't count as empty.
            let (own, up, down) = (row(y), row(y.saturating_sub(1)), row((y + 1).min(h - 1)));
            let mut found = Vec::new();
            let mut look = |x: usize| {
                let beside = own[x.saturating_sub(1)] & own[(x + 1).min(w - 1)] & (y == 0 || up[x]) & (y + 1 == h || down[x]);
                if own[x] && !beside {
                    found.push(RingPixel { x: x as u32, y: y as u32 });
                }
            };
            // Mostly there is nothing, so that many are done at once.
            const MANY: usize = 32;
            let mut from = 0;
            while from < w {
                let to = (from + MANY).min(w);
                let is_plain = from > 0 && to < w && to - from == MANY && {
                    let part = |row: &[bool], from: usize| <[bool; MANY]>::try_from(&row[from..from + MANY]).expect("that many");
                    let (me, left, right) = (part(own, from), part(own, from - 1), part(own, from + 1));
                    let (up, down) = (part(up, from), part(down, from));
                    !(0..MANY).fold(false, |any, i| any | (me[i] & !(left[i] & right[i] & up[i] & down[i])))
                };
                if !is_plain {
                    (from..to).for_each(&mut look);
                }
                from = to;
            }
            found
        })
        .collect();
    let mut starts = vec![0];
    for row in &rows {
        starts.push(starts[starts.len() - 1] + row.len());
    }
    Ring { pixels: rows.into_iter().flatten().collect(), rows: starts }
}

/// The colours at each ring pixel, and those 1, 2, 3 and so on pixels further in.
pub fn ring_layers<const N: usize>(sheet: &Sheet, shape: &[bool], ring: &Ring) -> [Vec<Ink>; N] {
    layers_of(&|at| sheet.pixels[at], shape, [sheet.width, sheet.height], ring)
}

fn layers_of<const N: usize>(pixel: &(impl Fn(usize) -> Pixel + Sync), shape: &[bool], size: [usize; 2], ring: &Ring) -> [Vec<Ink>; N] {
    let [w, h] = size.map(|v| v as isize);
    let index = |x: isize, y: isize| {
        (x >= 0 && y >= 0 && x < w && y < h).then_some((y * w + x) as usize)
    };
    let ink = |at: usize| {
        let [c, m, y, k, _] = pixel(at);
        [c, m, y, k]
    };
    let found: Vec<[Ink; N]> = ring
        .pixels
        .par_iter()
        .map(|me| {
            let (x, y) = (me.x as isize, me.y as isize);
            let own = (y * w + x) as usize;
            // Where the edge cuts through a thin outline, its purest colour is
            // in the faint pixel just outside the ring.
            let outside = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .into_iter()
                .filter_map(|(dx, dy)| index(x + dx, y + dy))
                .filter(|&i| !shape[i] && pixel(i)[4] >= FAINT)
                .max_by_key(|&i| pixel(i)[4]);

            // Inwards is where most of the artwork around this pixel is.
            let (mut inward_x, mut inward_y) = (0, 0);
            for dy in -3..=3 {
                for dx in -3..=3 {
                    if index(x + dx, y + dy).is_some_and(|i| shape[i]) {
                        inward_x += dx;
                        inward_y += dy;
                    }
                }
            }
            let length = ((inward_x * inward_x + inward_y * inward_y) as f32).sqrt().max(1.0);
            std::array::from_fn(|depth| {
                if depth == 0 {
                    return ink(outside.unwrap_or(own));
                }
                let step = |d: isize| (d as f32 / length * depth as f32).round() as isize;
                match index(x + step(inward_x), y + step(inward_y)) {
                    Some(i) if shape[i] => ink(i),
                    _ => ink(own),
                }
            })
        })
        .collect();
    std::array::from_fn(|depth| found.iter().map(|layers| layers[depth]).collect())
}

fn difference(a: Ink, b: Ink) -> u32 {
    (0..4).map(|i| u32::from(a[i].abs_diff(b[i]))).sum()
}

/// Which ring pixels are up to `STRETCH` pixels away from these, and some more.
fn around(ring: &Ring, these: &[bool], size: [usize; 2]) -> Vec<bool> {
    // In squares of that size, with room around them.
    let [wide, high] = size.map(|v| v / STRETCH as usize + 3);
    let square = |p: &RingPixel| (p.y as usize / STRETCH as usize + 1) * wide + p.x as usize / STRETCH as usize + 1;
    let mut squares = vec![false; wide * high];
    for (p, _) in ring.pixels.iter().zip(these).filter(|(_, is_one)| **is_one) {
        let at = square(p);
        [at - wide, at, at + wide].into_iter().for_each(|at| squares[at - 1..at + 2].fill(true));
    }
    ring.pixels.iter().map(|p| squares[square(p)]).collect()
}

/// How far four colours are off another one.
#[cfg(target_arch = "x86_64")]
#[inline]
fn four_off(four: &[Ink; 4], ink: Ink) -> std::arch::x86_64::__m128i {
    use std::arch::x86_64::*;
    // SAFETY: every 64-bit processor has SSE2, and this reads the 16 bytes of the four.
    unsafe {
        let (own, other) = (_mm_set1_epi32(i32::from_ne_bytes(ink)), _mm_loadu_si128(four.as_ptr().cast()));
        let off = _mm_or_si128(_mm_subs_epu8(own, other), _mm_subs_epu8(other, own));
        let pairs = _mm_add_epi16(_mm_and_si128(off, _mm_set1_epi16(0xff)), _mm_srli_epi16::<8>(off));
        _mm_madd_epi16(pairs, _mm_set1_epi16(1))
    }
}

/// How many of these have about the same colour.
fn count_alike(inks: &[Ink], ink: Ink) -> usize {
    let is_alike = |other: &&Ink| difference(**other, ink) <= ALIKE;
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::*;
        let (some, rest) = inks.as_chunks::<4>();
        let mut counts = [0_i32; 4];
        // SAFETY: every 64-bit processor has SSE2.
        unsafe {
            let (mut more, most) = (_mm_setzero_si128(), _mm_set1_epi32(ALIKE as i32));
            some.iter().for_each(|four| more = _mm_sub_epi32(more, _mm_cmpgt_epi32(four_off(four, ink), most)));
            _mm_storeu_si128(counts.as_mut_ptr().cast(), more);
        }
        some.len() * 4 - counts.iter().sum::<i32>() as usize + rest.iter().filter(is_alike).count()
    }
    #[cfg(not(target_arch = "x86_64"))]
    inks.iter().filter(is_alike).count()
}

/// How far these are off a colour, all added up, if that is less than `least`.
fn all_off(colours: &[Ink], weights: &[u32], ink: Ink, least: u64) -> Option<u64> {
    let mut cost = 0;
    #[cfg(target_arch = "x86_64")]
    let (colours, weights) = {
        use std::arch::x86_64::*;
        let ((some, rest), (some_weights, rest_weights)) = (colours.as_chunks::<4>(), weights.as_chunks::<4>());
        for (four, weights) in some.iter().zip(some_weights) {
            let mut sums = [0_u64; 2];
            // SAFETY: every 64-bit processor has SSE2, and this reads the 16 bytes of the weights.
            unsafe {
                let off = _mm_min_epi16(four_off(four, ink), _mm_set1_epi32(UNRELATED as i32));
                let weights = _mm_loadu_si128(weights.as_ptr().cast());
                let others = _mm_mul_epu32(_mm_srli_epi64::<32>(off), _mm_srli_epi64::<32>(weights));
                _mm_storeu_si128(sums.as_mut_ptr().cast(), _mm_add_epi64(_mm_mul_epu32(off, weights), others));
            }
            cost += sums[0] + sums[1];
            if cost >= least {
                return None;
            }
        }
        (rest, rest_weights)
    };
    for (&other, weight) in colours.iter().zip(weights) {
        cost += u64::from(weight * difference(other, ink).min(UNRELATED));
    }
    (cost < least).then_some(cost)
}

/// How much a ring pixel counts, by its squared distance. Whole numbers, so that it makes no
/// difference in which order they are added up.
fn weights() -> [u32; (ALONG * ALONG) as usize + 1] {
    std::array::from_fn(|far| ((-(far as f32) / 30.0).exp() * 32768.0).round() as u32)
}

/// The different colours near a ring pixel, and how much each counts. The first is its own.
#[derive(Default)]
struct Colourful {
    inks: Vec<Ink>,
    weights: Vec<u32>,
    last: usize,
}

impl Colourful {
    fn start(&mut self, mine: Ink) {
        self.inks.clear();
        self.weights.clear();
        self.inks.push(mine);
        self.weights.push(0);
        self.last = 0;
    }

    fn add(&mut self, ink: Ink, weight: u32) {
        // Mostly it is the same as the one before.
        if self.inks[self.last] != ink {
            self.last = self.inks.iter().position(|other| *other == ink).unwrap_or(self.inks.len());
            if self.last == self.inks.len() {
                self.inks.push(ink);
                self.weights.push(0);
            }
        }
        self.weights[self.last] += weight;
    }

    /// The colour most of them agree on.
    fn most_agreed(&self) -> Ink {
        // The colour closest to all the others. Unrelated colours all count the
        // same, so a few wild ones can't drag the result towards them.
        let (mut least, mut best) = (u64::MAX, self.inks[0]);
        for &ink in &self.inks {
            if let Some(cost) = all_off(&self.inks, &self.weights, ink, least) {
                (least, best) = (cost, ink);
            }
        }

        // Averaging only the colours like it keeps gradients along the edge smooth
        // without ever mixing two different colours.
        let (mut sum, mut total) = ([0_u64; 4], 0);
        for (&ink, &weight) in self.inks.iter().zip(&self.weights) {
            if difference(ink, best) <= ALIKE {
                total += u64::from(weight);
                for (s, i) in sum.iter_mut().zip(ink) {
                    *s += u64::from(weight) * u64::from(i);
                }
            }
        }
        if total == 0 { best } else { sum.map(|s| ((2 * s + total) / (2 * total)) as u8) }
    }
}

/// Artwork that was once cut out from a white background has edge pixels with
/// white mixed in. If a solid pixel right beside this one has the same inks in
/// the same proportions, only stronger, that is the real colour.
fn strengthen(pixel: &impl Fn(usize) -> Pixel, [w, h]: [usize; 2], me: &RingPixel, ink: Ink) -> Ink {
    let mine = ink.map(f32::from);
    if mine.iter().sum::<f32>() < 30.0 {
        return ink; // a white outline is meant to be white
    }
    let (mut weakest, mut result) = (0.985, ink);
    for dy in -2..=2_isize {
        for dx in -2..=2_isize {
            let (x, y) = (me.x as isize + dx, me.y as isize + dy);
            if x < 0 || y < 0 || x >= w as isize || y >= h as isize {
                continue;
            }
            let [c, m, ye, k, opacity] = pixel(y as usize * w + x as usize);
            if opacity < 250 {
                continue;
            }
            let other = [c, m, ye, k];
            let their = other.map(f32::from);
            let dot = |a: [f32; 4], b: [f32; 4]| (0..4).map(|i| a[i] * b[i]).sum::<f32>();
            let share = dot(mine, their) / dot(their, their).max(1.0);
            let same_mix = (0..4).all(|i| (mine[i] - share * their[i]).abs() < 8.0);
            if same_mix && share > 0.6 && share < weakest {
                (weakest, result) = (share, other);
            }
        }
    }
    result
}

/// Where the bleed gets its colours from.
struct Colours<'a> {
    corner: [usize; 2],
    inks: &'a [Ink],
    logo_of: &'a (dyn Fn(&RingPixel) -> Option<usize> + Sync),
    fields: &'a [(usize, Field)],
    of: Option<usize>,
}

impl Colours<'_> {
    /// The colour at a place whose nearest ring pixel is number `i`, and whether
    /// it belongs to the wanted logo.
    fn at(&self, ring: &Ring, i: usize, x: usize, y: usize) -> (Ink, bool) {
        if self.fields.is_empty() && self.of.is_none() {
            return (self.inks[i], false);
        }
        let logo = (self.logo_of)(&ring.pixels[i]);
        let field = self.fields.iter().find(|(of, _)| Some(*of) == logo);
        let ink = field.map_or(self.inks[i], |(_, field)| field.at(x + self.corner[0], y + self.corner[1]));
        (ink, logo.is_some() && logo == self.of)
    }
}

fn spread(sheet: &mut Sheet, shape: &[bool], ring: &Ring, colours: &Colours, bleed: f32) -> Vec<bool> {
    let w = sheet.width;
    let reach = bleed.ceil() as usize + 1;
    let mut own = vec![false; sheet.pixels.len()];
    let bands = sheet.pixels.par_chunks_mut(BAND * w).zip(own.par_chunks_mut(BAND * w));
    bands.enumerate().for_each_init(Vec::new, |near, (band, (pixels, own))| {
        let top = band * BAND;
        nearest(near, ring, w, top..top + pixels.len() / w, reach);
        for (i, (pixel, &(far, number))) in pixels.iter_mut().zip(&*near).enumerate() {
            let inside = shape[band * BAND * w + i];
            if inside && far > 0 {
                pixel[4] = 255;
                continue;
            }
            if far == u32::MAX {
                *pixel = [0; 5];
                continue;
            }
            let (x, y) = (i % w, band * BAND + i / w);
            let ink;
            (ink, own[i]) = colours.at(ring, number as usize, x, y);
            if inside {
                if pixel[4] < WEAK {
                    *pixel = solid(ink);
                }
                pixel[4] = 255;
            } else {
                // One more than the bleed, as distances count from the middle
                // of the ring pixel. The fraction gives a smooth outer edge.
                let cover = bleed + 1.0 - (far as f32).sqrt();
                *pixel = solid(ink);
                pixel[4] = (cover.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                if pixel[4] == 0 {
                    *pixel = [0; 5];
                }
            }
        }
    });
    own
}

fn solid([c, m, y, k]: Ink) -> Pixel {
    [c, m, y, k, 255]
}

#[cfg(test)]
mod tests {
    use super::*;

    const PINK: Ink = [0, 77, 0, 0];
    const PURPLE: Ink = [130, 230, 137, 148];

    fn sheet(draw: impl Fn(isize, isize) -> Pixel) -> Sheet {
        let mut sheet = Sheet::new(80, 80);
        for (i, p) in sheet.pixels.iter_mut().enumerate() {
            *p = draw(i as isize % 80, i as isize / 80);
        }
        sheet
    }

    /// Distance into the 40 x 40 square in the middle, from 0 at its edge.
    fn depth(x: isize, y: isize) -> isize {
        (x - 20).min(59 - x).min(y - 20).min(59 - y)
    }

    fn at(sheet: &Sheet, x: usize, y: usize) -> Pixel {
        sheet.pixels[y * 80 + x]
    }

    fn plain(sheet: &mut Sheet) {
        let logos = Logos::find(sheet);
        add_bleed(sheet, 7.0, &logos, &[]);
    }

    #[test]
    fn one_logo_can_be_changed_on_its_own() {
        // Two logos with a restless edge, and a mark in the bleed of one.
        let mut s = Sheet::new(400, 200);
        for (i, p) in s.pixels.iter_mut().enumerate() {
            let (x, y) = (i % 400, i / 400);
            if (40..180).contains(&x) && (50..150).contains(&y) || (230..350).contains(&x) && (60..140).contains(&y) {
                *p = solid(if (x / 12 + y / 12) % 4 == 0 { PURPLE } else { PINK });
            }
        }
        let logos = Logos::find(&s);
        assert_eq!(logos.count(), 2);
        s.marks = vec![(47 * 400 + 100, solid(PURPLE)), (47 * 400 + 101, [0, 0, 0, 255, 90])];
        let mut original = s.clone();
        paint_marks(&mut original);

        let made = |fixes: &[Fix]| {
            let mut s = s.clone();
            add_bleed(&mut s, 12.0, &logos, fixes);
            s.pixels
        };
        let mut changed = made(&[]);
        let mut change = |fix| {
            let patch = change_bleed(&original, [0, 0], 12.0, &logos, fix);
            for (i, pixel) in patch.pixels.iter().enumerate() {
                if let Some(pixel) = pixel {
                    changed[(patch.top + i / patch.width) * 400 + patch.left + i % patch.width] = *pixel;
                }
            }
            changed.clone()
        };
        let one = Fix { even: Some(0.5), ..Fix::nothing(0) };
        let two = Fix { clean: 3, even: Some(0.9), ..Fix::nothing(1) };
        assert!(change(one) == made(&[one]));
        assert!(change(two) == made(&[one, two]));
        let three = Fix { clean: 2, ..two };
        assert!(change(three) == made(&[one, three]));
        for colour in [None, Some([200, 40, 90])] {
            let solid = Fix { solid: Some(Solid { colour, choke: 3 }), ..two };
            assert!(change(solid) == made(&[one, solid]));
        }
        assert!(change(three) == made(&[one, three]));
        assert!(change(Fix::nothing(0)) == made(&[three]));
        assert!(change(Fix::nothing(1)) == made(&[]));
        // The artwork itself stays as it is.
        let pixels = made(&[one]);
        assert!((0..pixels.len()).all(|i| s.pixels[i][4] == 0 || pixels[i] == s.pixels[i]));
        // And the odd colour is gone from the bleed.
        assert!((60..130).all(|x| difference(PINK, pixels[155 * 400 + x][..4].try_into().unwrap()) < 60));
    }

    #[test]
    fn a_one_pixel_outline_decides_the_bleed() {
        let mut s = sheet(|x, y| match depth(x, y) {
            ..0 => [0; 5],
            0 => [0, 77, 0, 0, 241],
            _ => solid(PURPLE),
        });
        plain(&mut s);
        for x in 13..20 {
            assert_eq!(at(&s, x, 40), solid(PINK));
        }
        assert_eq!(at(&s, 12, 40)[4], 0);
        assert_eq!(at(&s, 21, 40), solid(PURPLE), "the artwork itself is untouched");
    }

    #[test]
    fn stray_pixels_on_the_edge_do_not_spread() {
        let mut s = sheet(|x, y| match depth(x, y) {
            ..0 => [0; 5],
            0 if y % 12 == 0 => [0, 0, 0, 255, 255],
            _ => solid(PINK),
        });
        plain(&mut s);
        assert!((25..55).all(|y| at(&s, 15, y) == solid(PINK)));
    }

    #[test]
    fn a_rim_that_keeps_changing_around_a_steady_outline_is_skipped() {
        // Like the neon lettering: red leftovers here and there on a pink line.
        let rim = [[13, 170, 40, 0, 230], [4, 249, 235, 0, 230], [20, 120, 0, 0, 230], [0, 221, 120, 0, 230]];
        let mut s = sheet(|x, y| match depth(x, y) {
            ..0 => [0; 5],
            0 => rim[((x + y) / 9 % 4) as usize],
            1..=2 => [21, 95, 0, 0, 255],
            _ => solid(PURPLE),
        });
        plain(&mut s);
        assert!((24..56).all(|y| difference([21, 95, 0, 0], at(&s, 16, y)[..4].try_into().unwrap()) < 12));
    }

    #[test]
    fn marks_can_be_lifted_off_again() {
        let mut s = sheet(|x, y| if depth(x, y) >= 0 { solid(PINK) } else { [0; 5] });
        let before = s.pixels.clone();
        s.marks = vec![(5, [153, 153, 153, 255, 255]), (5, [153, 153, 153, 255, 90]), (40 * 80 + 40, solid(PURPLE))];
        paint_marks(&mut s);
        assert!(s.pixels != before);
        lift_marks(&mut s);
        assert!(s.pixels == before && s.under_marks.is_empty());
    }

    #[test]
    fn two_colours_meet_without_mixing() {
        let mut s = sheet(|x, y| match depth(x, y) {
            ..0 => [0; 5],
            _ if y < 40 => solid(PINK),
            _ => solid(PURPLE),
        });
        plain(&mut s);
        assert!((20..60).all(|y| at(&s, 16, y) == solid(if y < 40 { PINK } else { PURPLE })));
    }

    #[test]
    fn white_halo_is_replaced_but_a_white_outline_stays() {
        let red = [0, 200, 180, 20, 255];
        let mut halo = sheet(|x, y| match depth(x, y) {
            ..0 => [0; 5],
            0 => [0, 170, 153, 17, 150],
            _ => red,
        });
        plain(&mut halo);
        assert_eq!(at(&halo, 16, 40), red);
        let mut white = sheet(|x, y| match depth(x, y) {
            ..0 => [0; 5],
            0 => [0, 0, 0, 0, 240],
            _ => red,
        });
        plain(&mut white);
        assert_eq!(at(&white, 16, 40), [0, 0, 0, 0, 255]);
    }

    #[test]
    fn faint_dust_gets_no_bleed() {
        let mut s = sheet(|x, y| if (x, y) == (40, 40) { [0, 0, 0, 255, 90] } else { [0; 5] });
        plain(&mut s);
        assert!(s.pixels.iter().all(|p| p[4] == 0));
    }
}
