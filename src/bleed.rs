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
    judge::{self, Bad},
    logos::Logos,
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
const UNRELATED: i32 = 100;
const ALIKE: i32 = 60;

/// The ring is skipped when, over a longer stretch of edge, less than this share
/// of it keeps its colour while a ring further in keeps it at least this much.
const DISAGREE: f32 = 0.5;
const AGREE: f32 = 0.7;
const STRETCH: isize = 24;
/// How many rings further in to try.
const INWARDS: usize = 3;

pub type Ink = [u8; 4];

struct RingPixel {
    x: u32,
    y: u32,
}

/// Ring pixels in reading order, with the start of each row.
pub struct Ring {
    pixels: Vec<RingPixel>,
    rows: Vec<usize>,
}

impl Ring {
    pub fn places(&self) -> impl Iterator<Item = (u32, u32)> {
        self.pixels.iter().map(|p| (p.x, p.y))
    }

    fn row(&self, y: isize) -> std::ops::Range<usize> {
        if y < 0 || y as usize + 1 >= self.rows.len() {
            return 0..0;
        }
        self.rows[y as usize]..self.rows[y as usize + 1]
    }

    /// Calls `found` with the number and squared distance of every ring pixel nearby.
    fn near(&self, me: &RingPixel, reach: isize, mut found: impl FnMut(usize, isize)) {
        let (x, y) = (me.x as isize, me.y as isize);
        for dy in -reach..=reach {
            let row = self.row(y + dy);
            let skip = self.pixels[row.clone()].partition_point(|p| (p.x as isize) < x - reach);
            for i in row.start + skip..row.end {
                let dx = self.pixels[i].x as isize - x;
                if dx > reach {
                    break;
                }
                let far = dx * dx + dy * dy;
                if far <= reach * reach {
                    found(i, far);
                }
            }
        }
    }

    /// Runs `agree` for the whole ring.
    fn settle(&self, inks: &[Ink]) -> Vec<Ink> {
        self.pixels.par_iter().enumerate().map(|(i, me)| agree(self, inks, me, inks[i])).collect()
    }

    /// How much of the edge around a ring pixel has the same colour as it.
    fn share(&self, inks: &[Ink], me: usize) -> f32 {
        let (mut same, mut all) = (0, 0);
        self.near(&self.pixels[me], STRETCH, |i, _| {
            all += 1;
            same += usize::from(difference(inks[i], inks[me]) <= ALIKE);
        });
        same as f32 / all as f32
    }
}

/// What to do differently for one logo.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Fix {
    pub logo: usize,
    /// How many pixels, from the edge inwards, to clean of odd colours.
    pub clean: usize,
    /// Evens out the bleed, from 0, a little, to 1, one colour.
    pub even: Option<f32>,
    /// An outline of one colour. The other two do nothing as long as it has that.
    pub solid: Option<Solid>,
}

impl Fix {
    pub fn nothing(logo: usize) -> Self {
        Self { logo, clean: 0, even: None, solid: None }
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
        let [close, far] = streaks.map(|streaks| judge::worst(&streaks));
        let (score, spot) = if far.0 > close.0 { far } else { close };
        Bad { logo, score, spot, area: logos.area(logo) }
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

/// A copy of an area with this much room around it, and where it starts.
pub fn cut(sheet: &Sheet, corner: [usize; 2], area: [usize; 4], room: usize) -> ([usize; 2], Sheet) {
    let start = |i: usize| area[i].saturating_sub(room).max(corner[i]);
    let end = |i: usize, size: usize| (area[i + 2] + room).min(corner[i] + size);
    let (left, right) = (start(0) - corner[0], end(0, sheet.width) - corner[0]);
    let (top, bottom) = (start(1) - corner[1], end(1, sheet.height) - corner[1]);
    let mut part = sheet.part(right - left, bottom - top);
    for (y, row) in part.pixels.chunks_mut(right - left).enumerate() {
        row.copy_from_slice(&sheet.pixels[(top + y) * sheet.width + left..][..right - left]);
    }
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
        clean(sheet, &shape, &edge, corner, fix.clean);
    }

    let mut inks = edge_colours(sheet, &shape, &ring);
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
    let layers: Vec<Vec<Ink>> =
        ring_layers(sheet, shape, ring).iter().map(|inks| ring.settle(inks)).collect();
    let chosen: Vec<Ink> = (0..ring.pixels.len())
        .into_par_iter()
        .map(|i| {
            let outer = layers[0][i];
            if ring.share(&layers[0], i) >= DISAGREE {
                return outer;
            }
            layers[1..].iter().find(|layer| ring.share(layer, i) >= AGREE).map_or(outer, |layer| layer[i])
        })
        .collect();
    let settled = ring.settle(&chosen);
    let strong: Vec<Ink> =
        ring.pixels.par_iter().zip(settled).map(|(p, ink)| strengthen(sheet, p, ink)).collect();
    ring.settle(&strong)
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
    let (w, h) = (sheet.width, sheet.height);
    let rows: Vec<Vec<RingPixel>> = (0..h)
        .into_par_iter()
        .map(|y| {
            let at = y * w;
            (0..w)
                .filter(|&x| {
                    shape[at + x]
                        && ((x > 0 && !shape[at + x - 1])
                            || (x + 1 < w && !shape[at + x + 1])
                            || (y > 0 && !shape[at + x - w])
                            || (y + 1 < h && !shape[at + x + w]))
                })
                .map(|x| RingPixel { x: x as u32, y: y as u32 })
                .collect()
        })
        .collect();
    let mut starts = vec![0];
    for row in &rows {
        starts.push(starts[starts.len() - 1] + row.len());
    }
    Ring { pixels: rows.into_iter().flatten().collect(), rows: starts }
}

/// The colours at each ring pixel, and those 1, 2 and 3 pixels further in.
fn ring_layers(sheet: &Sheet, shape: &[bool], ring: &Ring) -> [Vec<Ink>; INWARDS + 1] {
    let (w, h) = (sheet.width as isize, sheet.height as isize);
    let index = |x: isize, y: isize| {
        (x >= 0 && y >= 0 && x < w && y < h).then_some((y * w + x) as usize)
    };
    let ink = |at: usize| {
        let [c, m, y, k, _] = sheet.pixels[at];
        [c, m, y, k]
    };
    let found: Vec<[Ink; INWARDS + 1]> = ring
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
                .filter(|&i| !shape[i] && sheet.pixels[i][4] >= FAINT)
                .max_by_key(|&i| sheet.pixels[i][4]);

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

fn difference(a: Ink, b: Ink) -> i32 {
    (0..4).map(|i| (i32::from(a[i]) - i32::from(b[i])).abs()).sum()
}

/// The colour most of the neighbouring edge agrees on.
fn agree(ring: &Ring, inks: &[Ink], me: &RingPixel, mine: Ink) -> Ink {
    let mut near: Vec<(Ink, f32)> = Vec::with_capacity(64);
    ring.near(me, ALONG, |i, far| near.push((inks[i], (-(far as f32) / 30.0).exp())));

    // The colour closest to all the others. Unrelated colours all count the
    // same, so a few wild ones can't drag the result towards them.
    let cost = |ink: Ink| -> f32 {
        near.iter().map(|&(other, weight)| weight * difference(ink, other).min(UNRELATED) as f32).sum()
    };
    let mut best = (cost(mine), mine);
    for &(ink, _) in &near {
        if ink == best.1 {
            continue;
        }
        let cost = cost(ink);
        if cost < best.0 {
            best = (cost, ink);
        }
    }
    let best = best.1;

    // Averaging only the colours like it keeps gradients along the edge smooth
    // without ever mixing two different colours.
    let (mut sum, mut total) = ([0.0_f32; 4], 0.0);
    for &(ink, weight) in &near {
        if difference(ink, best) <= ALIKE {
            total += weight;
            for (s, i) in sum.iter_mut().zip(ink) {
                *s += weight * f32::from(i);
            }
        }
    }
    if total == 0.0 { best } else { sum.map(|s| (s / total + 0.5) as u8) }
}

/// Artwork that was once cut out from a white background has edge pixels with
/// white mixed in. If a solid pixel right beside this one has the same inks in
/// the same proportions, only stronger, that is the real colour.
fn strengthen(sheet: &Sheet, me: &RingPixel, ink: Ink) -> Ink {
    let mine = ink.map(f32::from);
    if mine.iter().sum::<f32>() < 30.0 {
        return ink; // a white outline is meant to be white
    }
    let (mut weakest, mut result) = (0.985, ink);
    for dy in -2..=2_isize {
        for dx in -2..=2_isize {
            let (x, y) = (me.x as isize + dx, me.y as isize + dy);
            if x < 0 || y < 0 || x >= sheet.width as isize || y >= sheet.height as isize {
                continue;
            }
            let [c, m, ye, k, opacity] = sheet.pixels[y as usize * sheet.width + x as usize];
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
    const BAND: usize = 64;
    let w = sheet.width;
    let reach = bleed.ceil() as isize + 1;
    let mut own = vec![false; sheet.pixels.len()];
    let bands = sheet.pixels.par_chunks_mut(BAND * w).zip(own.par_chunks_mut(BAND * w));
    bands.enumerate().for_each(|(band, (pixels, own))| {
        let top = (band * BAND) as isize;
        let rows = (pixels.len() / w) as isize;
        // Squared distance to the nearest ring pixel so far, and its number.
        let mut nearest = vec![(i32::MAX, 0_u32); pixels.len()];
        for y in top - reach..top + rows + reach {
            for i in ring.row(y) {
                let p = &ring.pixels[i];
                let left = (p.x as isize - reach).max(0);
                let right = (p.x as isize + reach).min(w as isize - 1);
                for row in (y - reach).max(top)..=(y + reach).min(top + rows - 1) {
                    let dy = row - y;
                    let at = ((row - top) * w as isize) as usize;
                    for x in left..=right {
                        let dx = x - p.x as isize;
                        let far = (dx * dx + dy * dy) as i32;
                        let slot = &mut nearest[at + x as usize];
                        if far < slot.0 {
                            *slot = (far, i as u32);
                        }
                    }
                }
            }
        }
        for (i, (pixel, (far, number))) in pixels.iter_mut().zip(nearest).enumerate() {
            let inside = shape[band * BAND * w + i];
            if inside && far > 0 {
                pixel[4] = 255;
                continue;
            }
            if far == i32::MAX {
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
