//! What was done to a file before anything else is made of it: parts of a PDF that are
//! left out, and a background of one colour that is made see-through.
//!
//! It is kept by the place of the file, so that every mode opens it the same way. The
//! file itself never changes.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use rayon::prelude::*;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edits {
    /// The parts of a PDF that are left out, by the order in which they are painted.
    pub hidden: Vec<usize>,
    /// Shapes in the colour of the background, put in to look as if it showed there. Where
    /// they are, nothing is left. Also by the order in which they are painted.
    pub holes: Vec<usize>,
    pub cut: Cut,
    /// Parts that were selected and deleted, or all but them, the first first.
    pub erased: Vec<Erase>,
    /// The registration marks are left out.
    pub no_marks: bool,
    /// Outlines of what gets no bleed, like a registration mark. From 0 to 1 across and
    /// down the picture.
    pub no_bleed: Vec<Vec<[f32; 2]>>,
    /// Colours of shapes that are changed into others: from and to.
    pub recolour: Vec<([u8; 4], [u8; 4])>,
    /// Everything is white but the marks: shapes, colour blends and pictures.
    pub white: bool,
}

impl Edits {
    pub fn is_empty(&self) -> bool {
        self.hidden.is_empty() && self.holes.is_empty() && self.cut.points.is_empty() && self.erased.is_empty() && !self.no_marks && self.no_bleed.is_empty() && self.recolour.is_empty() && !self.white
    }
}

/// What is inside an outline is deleted, or what is outside it.
#[derive(Clone, Debug, PartialEq)]
pub struct Erase {
    /// From 0 to 1 across and down the picture.
    pub outline: Vec<[f32; 2]>,
    pub outside: bool,
}

/// Keeps what is inside the outlines of `no_bleed` apart, the way registration marks
/// are, so that it gets no bleed and the bleed of the rest goes under it.
pub fn keep_apart(sheet: &mut crate::sheet::Sheet, edits: &Edits) {
    if edits.no_bleed.is_empty() {
        return;
    }
    let outlines: Vec<Erase> = edits.no_bleed.iter().map(|outline| Erase { outline: outline.clone(), outside: false }).collect();
    let Some(inside) = erased(sheet.width, sheet.height, &outlines) else { return };
    // Those painted on go first, so that they are only taken once.
    crate::bleed::lift_marks(sheet);
    for (at, inside) in inside.into_iter().enumerate() {
        if inside && sheet.pixels[at][4] > 0 {
            sheet.marks.push((at, std::mem::replace(&mut sheet.pixels[at], [0; 5])));
        }
    }
}

/// Which pixels these delete, if any. Part of a pixel counts by its middle.
pub fn erased(width: usize, height: usize, all: &[Erase]) -> Option<Vec<bool>> {
    if all.is_empty() {
        return None;
    }
    let mut gone = vec![false; width * height];
    gone.par_chunks_mut(width.max(1)).enumerate().for_each(|(y, row)| {
        let down = (y as f32 + 0.5) / height as f32;
        for erase in all {
            // Where the outline crosses the middle of the row, in pixels.
            let line = &erase.outline;
            let mut crossings: Vec<f32> = (0..line.len())
                .filter_map(|at| {
                    let ([x1, y1], [x2, y2]) = (line[at], line[(at + 1) % line.len()]);
                    ((y1 <= down) != (y2 <= down)).then(|| (x1 + (down - y1) / (y2 - y1) * (x2 - x1)) * width as f32)
                })
                .collect();
            crossings.sort_by(f32::total_cmp);
            let mut inside = vec![false; width];
            for pair in crossings.chunks_exact(2) {
                let from = (pair[0] - 0.5).ceil().clamp(0.0, width as f32) as usize;
                let to = (pair[1] - 0.5).ceil().clamp(0.0, width as f32) as usize;
                inside[from..to.max(from)].fill(true);
            }
            for (pixel, inside) in row.iter_mut().zip(inside) {
                *pixel |= inside != erase.outside;
            }
        }
    });
    Some(gone)
}

/// Takes away a background that has one colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Cut {
    /// Where it was clicked, from 0 to 1 across and down the picture.
    pub points: Vec<[f32; 2]>,
    /// For each click, what was selected then: the background only goes inside that.
    /// Nothing for the whole picture.
    pub within: Vec<Vec<Vec<[f32; 2]>>>,
    /// How different a colour may be to still belong to it, from 0 to 100.
    pub tolerance: f32,
    /// Also where that colour is closed in by something else.
    pub everywhere: bool,
    /// How far in the edge gets its colour from, in pixels, so that nothing of the
    /// background is left in it. The artwork stays as large as it is.
    pub repair: usize,
    /// How much to round off the edge, in pixels.
    pub smooth: f32,
    /// How far in the edge fades, in pixels.
    pub feather: f32,
    /// How much of the outside of the artwork is taken off, in pixels: what was left of
    /// the background around it.
    pub shave: f32,
}

pub const MOST_REPAIR: usize = 12;
pub const MOST_SMOOTH: f32 = 10.0;
pub const MOST_FEATHER: f32 = 20.0;
pub const MOST_SHAVE: f32 = 8.0;

impl Default for Cut {
    fn default() -> Self {
        Self { points: Vec::new(), within: Vec::new(), tolerance: 12.0, everywhere: false, repair: 2, smooth: 0.0, feather: 0.0, shave: 0.0 }
    }
}

// ----------------------------------------------------------------- by file

static ALL: Mutex<BTreeMap<PathBuf, Edits>> = Mutex::new(BTreeMap::new());

fn all() -> MutexGuard<'static, BTreeMap<PathBuf, Edits>> {
    ALL.lock().unwrap_or_else(|broken| broken.into_inner())
}

/// What was done to this file.
pub fn of(file: &Path) -> Edits {
    all().get(file).cloned().unwrap_or_default()
}

/// The parts of a PDF that make up its background, and those that leave holes, as far as
/// it was opened.
static BACKGROUNDS: Mutex<BTreeMap<PathBuf, (Vec<usize>, Vec<usize>)>> = Mutex::new(BTreeMap::new());

pub fn found_background(file: &Path, found: (Vec<usize>, Vec<usize>)) {
    BACKGROUNDS.lock().unwrap_or_else(|broken| broken.into_inner()).insert(file.to_owned(), found);
}

/// Those, if it has a background that can be taken away.
pub fn background_of(file: &Path) -> Option<(Vec<usize>, Vec<usize>)> {
    let all = BACKGROUNDS.lock().unwrap_or_else(|broken| broken.into_inner());
    all.get(file).filter(|(below, _)| !below.is_empty()).cloned()
}

/// Whether the background of this file is taken away.
pub fn is_without_background(file: &Path) -> bool {
    let Some((below, _)) = background_of(file) else { return false };
    all().get(file).is_some_and(|edits| below.iter().all(|part| edits.hidden.contains(part)))
}

/// Takes the background away, or brings it back. Gives true if that changes anything.
pub fn take_background(file: &Path, away: bool) -> bool {
    let Some((below, holes)) = background_of(file) else { return false };
    let mut edits = of(file);
    for (list, these) in [(&mut edits.hidden, below), (&mut edits.holes, holes)] {
        list.retain(|part| !these.contains(part));
        if away {
            list.extend(these);
            list.sort_unstable();
        }
    }
    set(file, edits)
}

/// The colours of shapes in each file, the most used first, with how many pixels each
/// covers, and whether they are red, green and blue.
#[derive(Clone, Debug, Default)]
pub struct Colours {
    pub all: Vec<([u8; 4], usize)>,
    pub rgb: bool,
}

static COLOURS: Mutex<BTreeMap<PathBuf, Colours>> = Mutex::new(BTreeMap::new());

pub fn found_colours(file: &Path, colours: Colours) {
    COLOURS.lock().unwrap_or_else(|broken| broken.into_inner()).insert(file.to_owned(), colours);
}

pub fn colours_of(file: &Path) -> Option<Colours> {
    COLOURS.lock().unwrap_or_else(|broken| broken.into_inner()).get(file).filter(|found| !found.all.is_empty()).cloned()
}

/// The colour a shape gets instead of this one, if it was changed.
pub fn recoloured(all: &[([u8; 4], [u8; 4])], ink: [f32; 4]) -> Option<[f32; 4]> {
    let close = |from: &[u8; 4]| from.iter().zip(ink).all(|(&a, b)| (f32::from(a) - b).abs() <= 1.5);
    all.iter().find(|(from, _)| close(from)).map(|(_, to)| to.map(f32::from))
}

/// The files that have registration marks, as far as they were opened.
static MARKS: Mutex<BTreeMap<PathBuf, bool>> = Mutex::new(BTreeMap::new());

pub fn found_marks(file: &Path, found: bool) {
    MARKS.lock().unwrap_or_else(|broken| broken.into_inner()).insert(file.to_owned(), found);
}

/// Whether the file has registration marks, once that is known.
pub fn marks_known(file: &Path) -> Option<bool> {
    MARKS.lock().unwrap_or_else(|broken| broken.into_inner()).get(file).copied()
}

pub fn has_marks(file: &Path) -> bool {
    MARKS.lock().unwrap_or_else(|broken| broken.into_inner()).get(file).copied().unwrap_or(false)
}

/// Leaves the marks out, or brings them back. Gives true if that changes anything.
pub fn take_marks(file: &Path, away: bool) -> bool {
    set(file, Edits { no_marks: away, ..of(file) })
}

/// Forgets what was done to this file.
pub fn forget(file: &Path) {
    all().remove(file);
}

/// Gives true if that changes anything.
pub fn set(file: &Path, edits: Edits) -> bool {
    let mut all = all();
    let now = all.entry(file.to_owned()).or_default();
    let changed = *now != edits;
    *now = edits;
    changed
}

// --------------------------------------------------------------- background

/// Further from the mix of two colours than this, it isn't a mix of them.
const OFF: f32 = 45.0;
/// With less of the artwork in it than this, a pixel goes with the background.
const LEAST: f32 = 0.25;

pub type Colour = [u8; 4];

/// Makes the background see-through. `seen` tells how a colour looks on screen, and
/// `scale` is how many pixels there are for each of the picture the sizes are meant for.
/// `judge` has the colours that tell what is background, if those are not the ones the
/// pixels end up with, as when colours were changed into others.
pub fn cut(wide: usize, colours: &mut [Colour], judge: Option<&[Colour]>, opacity: &mut [u8], seen: impl Fn(Colour) -> [f32; 3] + Sync, cut: &Cut, scale: f32) {
    let high = colours.len() / wide.max(1);
    if cut.points.is_empty() || high == 0 {
        return;
    }
    let judge = judge.filter(|judge| judge.len() == colours.len());
    let (gone, behind) = background(wide, judge.unwrap_or(colours), colours, opacity, &seen, cut);
    let is_in = |x: isize, y: isize| x >= 0 && y >= 0 && x < wide as isize && y < high as isize;
    let around = |at: usize| {
        let (x, y) = ((at % wide) as isize, (at / wide) as isize);
        (-1..=1).flat_map(move |dy| (-1..=1).map(move |dx| (x + dx, y + dy)))
            .filter(move |&(nx, ny)| is_in(nx, ny) && (nx, ny) != (x, y))
            .map(move |(x, y)| y as usize * wide + x as usize)
    };
    let pixels = |v: f32| v * scale;

    // The edge of the artwork in layers, from the outside in.
    let repair = pixels(cut.repair as f32).round() as usize;
    let deepest = repair.max(2) + 1;
    let mut depth = vec![0_u8; colours.len()];
    let first: Vec<u32> = (0..colours.len() as u32)
        .into_par_iter()
        .filter(|&at| gone[at as usize] == 0 && opacity[at as usize] > 0 && around(at as usize).any(|near| gone[near] > 0))
        .collect();
    first.iter().for_each(|&at| depth[at as usize] = 1);
    let mut layers = vec![first];
    for level in 2..=deepest {
        let mut next = Vec::new();
        for &at in &layers[level - 2] {
            for near in around(at as usize) {
                if depth[near] == 0 && gone[near] == 0 && opacity[near] > 0 {
                    depth[near] = level as u8;
                    next.push(near as u32);
                }
            }
        }
        layers.push(next);
    }

    // The average of those beside it that this is true for.
    let average = |colours: &[Colour], at: usize, counts: &dyn Fn(usize) -> bool| -> Option<Colour> {
        let (mut sum, mut count) = ([0_u32; 4], 0);
        for near in around(at).filter(|&near| counts(near)) {
            sum.iter_mut().zip(colours[near]).for_each(|(sum, v)| *sum += u32::from(v));
            count += 1;
        }
        (count > 0).then(|| sum.map(|v| ((v + count / 2) / count) as u8))
    };
    // How much of a pixel is artwork, if it is a mix of that and the background.
    let share = |own: Colour, of: Colour, behind: [f32; 3]| -> Option<f32> {
        let (own, of) = (seen(own), seen(of));
        let whole: [f32; 3] = std::array::from_fn(|i| of[i] - behind[i]);
        let length: f32 = whole.iter().map(|v| v * v).sum();
        if length < 400.0 {
            return None;
        }
        let part = (0..3).map(|i| (own[i] - behind[i]) * whole[i]).sum::<f32>() / length;
        let off = (0..3).map(|i| (own[i] - behind[i] - part * whole[i]).powi(2)).sum::<f32>().sqrt();
        (off < OFF).then_some(part.clamp(0.0, 1.0))
    };
    let behind_at = |at: usize| around(at).find(|&near| gone[near] > 0).map(|near| behind[gone[near] as usize - 1]);

    // Colours go from the inside out. The soft edge the artwork had stays soft.
    let mut soft: Vec<(u32, f32)> = Vec::new();
    // Deep inside first, where nothing of the background can be, to know what is mixed.
    let mut old: Vec<Vec<Colour>> = vec![Vec::new(); deepest];
    for level in (1..deepest).rev() {
        let layer = &layers[level - 1];
        let new: Vec<Option<Colour>> = layer
            .par_iter()
            .map(|&at| average(colours, at as usize, &|near| depth[near] as usize == level + 1))
            .collect();
        if level <= 2 {
            let mixed = layer.par_iter().zip(&new).filter_map(|(&at, new)| {
                let behind = match level {
                    1 => behind_at(at as usize)?,
                    _ => around(at as usize).filter(|&near| depth[near] == 1).find_map(&behind_at)?,
                };
                let part = share(colours[at as usize], (*new)?, behind)?;
                (part < 0.97).then_some((at, part))
            });
            soft.par_extend(mixed);
        }
        old[level] = layer.iter().map(|&at| colours[at as usize]).collect();
        for (&at, new) in layer.iter().zip(new) {
            colours[at as usize] = new.unwrap_or(colours[at as usize]);
        }
    }
    // Deeper than that, only what was mixed keeps its new colour.
    let mixed: HashSet<u32> = soft.iter().map(|&(at, _)| at).collect();
    for level in repair + 1..deepest {
        for (&at, old) in layers[level - 1].iter().zip(&old[level]) {
            if !mixed.contains(&at) {
                colours[at as usize] = *old;
            }
        }
    }

    // What was taken for background right beside the artwork can have some of it too.
    let mut outside: Vec<u32> = Vec::new();
    let reach = (pixels(cut.smooth) * 1.5).ceil() as usize + 1;
    let mut last = layers[0].clone();
    let mut reached = vec![false; colours.len()];
    for _ in 0..reach {
        let mut next = Vec::new();
        for &at in &last {
            for near in around(at as usize) {
                if gone[near] > 0 && !std::mem::replace(&mut reached[near], true) {
                    next.push(near as u32);
                }
            }
        }
        let new: Vec<Option<Colour>> = next
            .par_iter()
            .map(|&at| average(colours, at as usize, &|near| gone[near] == 0 && opacity[near] > 0 || depth[near] == u8::MAX))
            .collect();
        if outside.is_empty() && cut.smooth == 0.0 {
            let mixed = next.par_iter().zip(&new).filter_map(|(&at, new)| {
                let part = share(colours[at as usize], (*new)?, behind[gone[at as usize] as usize - 1])?;
                (part > LEAST).then_some((at, part))
            });
            soft.par_extend(mixed);
        }
        next.iter().zip(new).for_each(|(&at, new)| {
            colours[at as usize] = new.unwrap_or(colours[at as usize]);
            depth[at as usize] = u8::MAX;
        });
        outside.extend(&next);
        last = next;
    }

    // How much of every pixel stays.
    let mut stays: Vec<u8> = gone.par_iter().map(|&gone| if gone > 0 { 0 } else { 255 }).collect();
    if cut.smooth > 0.0 {
        let much = pixels(cut.smooth);
        let blurred = blur(&stays, wide, much);
        // As sharp as an edge usually is.
        let steep = (much * 2.0).max(1.0);
        stays = blurred.into_par_iter().map(|v| ((f32::from(v) - 127.5) * steep + 127.5).clamp(0.0, 255.0) as u8).collect();
    } else {
        soft.iter().for_each(|&(at, part)| stays[at as usize] = (part * 255.0 + 0.5) as u8);
    }
    if cut.feather > 0.0 {
        let blurred = blur(&stays, wide, pixels(cut.feather) * 0.5);
        stays.par_iter_mut().zip(blurred).for_each(|(stays, v)| *stays = (*stays).min((2 * u32::from(v)).saturating_sub(255) as u8));
    }
    opacity.par_iter_mut().zip(stays).for_each(|(opacity, stays)| {
        *opacity = ((u32::from(*opacity) * u32::from(stays) + 127) / 255) as u8;
    });
    shave(wide, opacity, pixels(cut.shave));
}

/// Takes this many pixels off the outside of the artwork, all round. What is less than
/// half there counts as outside, so faint pixels at the edge go first.
fn shave(wide: usize, opacity: &mut [u8], much: f32) {
    let steps = much.round() as usize;
    if steps == 0 || wide == 0 {
        return;
    }
    let high = opacity.len() / wide;
    let near = |at: usize| {
        let (x, y) = (at % wide, at / wide);
        let xs = x.saturating_sub(1)..(x + 2).min(wide);
        (y.saturating_sub(1)..(y + 2).min(high)).flat_map(move |y| xs.clone().map(move |x| y * wide + x))
    };
    let mut out: Vec<bool> = opacity.par_iter().map(|&v| v < 128).collect();
    let mut last: Vec<usize> = (0..opacity.len()).into_par_iter().filter(|&at| !out[at] && near(at).any(|n| out[n])).collect();
    for step in 0..steps {
        // Every other step goes straight across only, so that it shrinks about as much as
        // a circle would.
        let straight = step % 2 == 1;
        let mut next = Vec::new();
        for &at in &last {
            if out[at] {
                continue;
            }
            out[at] = true;
            opacity[at] = 0;
            for n in near(at) {
                let across = n % wide == at % wide || n / wide == at / wide;
                if !out[n] && (!straight || across) {
                    next.push(n);
                }
            }
        }
        last = next;
    }
    opacity.par_iter_mut().zip(&out).filter(|(_, out)| **out).for_each(|(v, _)| *v = 0);
}

/// Which pixels belong to the background, as they are like where was clicked in `colours`:
/// the number of the click each goes with, or zero. And for each click how that place looks
/// in `shown`, the colours the pixels have.
fn background(wide: usize, colours: &[Colour], shown: &[Colour], opacity: &[u8], seen: &(impl Fn(Colour) -> [f32; 3] + Sync), cut: &Cut) -> (Vec<u8>, Vec<[f32; 3]>) {
    let high = colours.len() / wide;
    let (mut gone, mut behind) = (vec![0_u8; colours.len()], Vec::new());
    let much = cut.tolerance / 100.0 * 255.0 + 0.5;
    for (click, &[x, y]) in cut.points.iter().enumerate().take(250) {
        // Only inside what was selected for this click, if anything was.
        let outlines = cut.within.get(click).filter(|outlines| !outlines.is_empty());
        let inside = outlines.and_then(|outlines| {
            let all: Vec<Erase> = outlines.iter().map(|outline| Erase { outline: outline.clone(), outside: false }).collect();
            erased(wide, high, &all)
        });
        let place = |v: f32, size: usize| ((v * size as f32) as usize).min(size - 1);
        let (x, y) = (place(x, wide), place(y, high));
        // One pixel can be off, so its neighbours count as well.
        let (mut sum, mut looks, mut count) = ([0.0; 3], [0.0; 3], 0.0);
        for y in y.saturating_sub(1)..(y + 2).min(high) {
            for x in x.saturating_sub(1)..(x + 2).min(wide) {
                let at = y * wide + x;
                if opacity[at] > 0 {
                    sum.iter_mut().zip(seen(colours[at])).for_each(|(sum, v)| *sum += v);
                    looks.iter_mut().zip(seen(shown[at])).for_each(|(sum, v)| *sum += v);
                    count += 1.0;
                }
            }
        }
        if count == 0.0 {
            continue;
        }
        let like = sum.map(|v| v / count);
        behind.push(looks.map(|v| v / count));
        let number = behind.len() as u8;
        let fits = |at: usize| {
            inside.as_ref().is_none_or(|inside| inside[at]) && opacity[at] > 0 && seen(colours[at]).iter().zip(like).all(|(a, b)| (a - b).abs() <= much)
        };
        if cut.everywhere {
            gone.par_iter_mut().enumerate().filter(|(at, gone)| **gone == 0 && fits(*at)).for_each(|(_, gone)| *gone = number);
            continue;
        }
        // Worked out for every pixel at once, as that is the slow part.
        let fits: Vec<bool> = (0..colours.len()).into_par_iter().map(|at| gone[at] == 0 && fits(at)).collect();
        let fits = |at: usize| fits[at];
        // Whole stretches of a row at a time.
        let mut todo = vec![(x, y)];
        while let Some((x, y)) = todo.pop() {
            let row = y * wide;
            if gone[row + x] > 0 || !fits(row + x) {
                continue;
            }
            let (mut left, mut right) = (x, x + 1);
            while left > 0 && gone[row + left - 1] == 0 && fits(row + left - 1) {
                left -= 1;
            }
            while right < wide && gone[row + right] == 0 && fits(row + right) {
                right += 1;
            }
            gone[row + left..row + right].fill(number);
            for y in [y.checked_sub(1), Some(y + 1).filter(|&y| y < high)].into_iter().flatten() {
                let mut inside = false;
                for x in left..right {
                    let at = y * wide + x;
                    let on = gone[at] == 0 && fits(at);
                    if on && !inside {
                        todo.push((x, y));
                    }
                    inside = on;
                }
            }
        }
    }
    (gone, behind)
}

/// Whether the background is gone at this place, and the click that did it.
pub fn click_at(wide: usize, colours: &[Colour], opacity: &[u8], seen: impl Fn(Colour) -> [f32; 3] + Sync, all: &Cut, at: usize) -> Option<usize> {
    (0..all.points.len()).find(|&i| {
        let within = all.within.get(i).cloned().into_iter().collect();
        let one = Cut { points: vec![all.points[i]], within, ..all.clone() };
        background(wide, colours, colours, opacity, &seen, &one).0[at] > 0
    })
}

/// Twice the average of everything close by, which is nearly the same as a soft round
/// brush. `much` is how far that reaches, in pixels.
fn blur(values: &[u8], wide: usize, much: f32) -> Vec<u8> {
    let reach = (much.round() as usize).max(1);
    let (mut now, mut wide) = (values.to_vec(), wide);
    for _ in 0..4 {
        (now, wide) = blur_rows(&now, wide, reach);
    }
    now
}

/// Only across, and gives the result on its side.
fn blur_rows(values: &[u8], wide: usize, reach: usize) -> (Vec<u8>, usize) {
    /// Columns that are made together.
    const BAND: usize = 64;
    let high = values.len() / wide;
    let mut out = vec![0_u8; values.len()];
    out.par_chunks_mut(BAND * high).enumerate().for_each(|(band, out)| {
        let (from, count) = (band * BAND, out.len() / high);
        for (y, row) in values.chunks_exact(wide).enumerate() {
            // Beyond the sides it goes on like the last pixel.
            let value = |x: isize| u32::from(row[x.clamp(0, wide as isize - 1) as usize]);
            let (reach, size) = (reach as isize, 2 * reach as u32 + 1);
            let mut sum: u32 = (from as isize - reach..=from as isize + reach).map(value).sum();
            for i in 0..count {
                out[i * high + y] = ((sum + size / 2) / size) as u8;
                let x = (from + i) as isize;
                sum = sum + value(x + reach + 1) - value(x - reach);
            }
        }
    });
    (out, high)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Colour = [255, 255, 255, 0];
    const BLUE: Colour = [20, 60, 200, 0];

    fn seen([r, g, b, _]: Colour) -> [f32; 3] {
        [r, g, b].map(f32::from)
    }

    /// A blue circle with a soft edge and a white middle, on white.
    fn ring(wide: usize) -> (Vec<Colour>, Vec<u8>) {
        let colours = (0..wide * wide).map(|at| {
            let far = ((at % wide) as f32 + 0.5 - 100.0).hypot((at / wide) as f32 + 0.5 - 100.0);
            let part = (80.5 - far).clamp(0.0, 1.0) * (far - 29.5).clamp(0.0, 1.0);
            std::array::from_fn(|i| (f32::from(WHITE[i]) + (f32::from(BLUE[i]) - f32::from(WHITE[i])) * part + 0.5) as u8)
        });
        (colours.collect(), vec![255; wide * wide])
    }

    #[test]
    fn a_background_goes_without_a_white_edge() {
        let (colours, opacity) = ring(200);
        let try_it = |one: &Cut| {
            let (mut colours, mut opacity) = (colours.clone(), opacity.clone());
            cut(200, &mut colours, None, &mut opacity, seen, one, 1.0);
            (colours, opacity)
        };
        let corner = Cut { points: vec![[0.01, 0.01]], ..Cut::default() };
        let full = |opacity: &[u8]| opacity.iter().map(|&v| f32::from(v) / 255.0).sum::<f32>();
        let whole = std::f32::consts::PI * 80.0 * 80.0;
        for repair in [0, 2, 4] {
            let (new, left) = try_it(&Cut { repair, ..corner.clone() });
            // Outside is gone, the middle isn't, and it is as large as it was.
            assert_eq!((left[0], left[100 * 200 + 100]), (0, 255));
            assert!((full(&left) / whole - 1.0).abs() < 0.006, "{} {whole}", full(&left));
            // Nothing that can be seen of the outer edge is lighter than the blue.
            let outer = (0..new.len()).filter(|at| ((at % 200) as f32 - 99.5).hypot((at / 200) as f32 - 99.5) > 60.0);
            let lightest = outer.filter(|&at| left[at] > 0).map(|at| new[at][0]).max().unwrap();
            assert!(lightest <= 24, "{repair}: {lightest}");
        }
        // Everywhere takes the middle too.
        let (_, left) = try_it(&Cut { everywhere: true, ..corner.clone() });
        let ring = whole - std::f32::consts::PI * 30.0 * 30.0;
        assert!(left[100 * 200 + 100] == 0 && (full(&left) / ring - 1.0).abs() < 0.01);
        // Smoother is still as large, and softer is smaller.
        let (new, left) = try_it(&Cut { smooth: 3.0, ..corner.clone() });
        assert!((full(&left) / whole - 1.0).abs() < 0.01, "{} {whole}", full(&left));
        assert!((0..new.len()).all(|at| left[at] == 0 || new[at][2] >= 199));
        let (_, left) = try_it(&Cut { feather: 8.0, ..corner.clone() });
        assert!((0.8..0.97).contains(&(full(&left) / whole)), "{}", full(&left) / whole);
        // Removing the fringe takes 3 pixels off the outside, and the hole in the middle is
        // left as it is.
        let (_, left) = try_it(&Cut { shave: 3.0, ..corner.clone() });
        let smaller = std::f32::consts::PI * 77.0 * 77.0;
        assert!((full(&left) / smaller - 1.0).abs() < 0.02, "{} {smaller}", full(&left));
        assert_eq!(left[100 * 200 + 100], 255);
        // A click is found again.
        let found = |x: usize| click_at(200, &colours, &opacity, seen, &corner, 100 * 200 + x);
        assert_eq!([found(5), found(50), found(100)], [Some(0), None, None]);
    }

    #[test]
    fn an_area_can_be_kept_without_bleed() {
        use crate::{bleed::add_bleed, logos::Logos, sheet::Sheet};
        let mut sheet = Sheet::new(200, 100);
        for y in 30..70 {
            for x in 20..60 {
                sheet.pixels[y * 200 + x] = [255, 0, 0, 0, 255];
            }
            for x in 140..150 {
                sheet.pixels[y * 200 + x] = [0, 0, 0, 255, 255];
            }
        }
        let edits = Edits { no_bleed: vec![vec![[0.6, 0.2], [0.9, 0.2], [0.9, 0.8], [0.6, 0.8]]], ..Edits::default() };
        keep_apart(&mut sheet, &edits);
        assert_eq!(sheet.marks.len(), 400);
        let logos = Logos::find(&sheet);
        add_bleed(&mut sheet, 6.0, &logos, &[]);
        let at = |x: usize, y: usize| sheet.pixels[y * 200 + x];
        // The logo gets bleed, the area doesn't, and is still there.
        assert_eq!(at(63, 50)[4], 255);
        assert_eq!(at(145, 50), [0, 0, 0, 255, 255]);
        assert_eq!(at(153, 50)[4], 0);
        assert_eq!(at(137, 50)[4], 0);
    }

    #[test]
    fn edits_are_kept_by_file() {
        let file = Path::new("edits test.pdf");
        let edits = Edits { hidden: vec![3], ..Edits::default() };
        assert!(set(file, edits.clone()) && !set(file, edits.clone()));
        assert_eq!(of(file), edits);
        assert!(set(file, Edits::default()) && of(file).is_empty());
    }

    #[test]
    fn what_is_outside_or_inside_a_selection_is_deleted() {
        let square = vec![[0.25, 0.25], [0.75, 0.25], [0.75, 0.75], [0.25, 0.75]];
        let count = |outside: bool| {
            let gone = erased(8, 8, &[Erase { outline: square.clone(), outside }]).unwrap();
            (gone.iter().filter(|gone| **gone).count(), gone[3 * 8 + 3], gone[0])
        };
        assert_eq!(count(false), (16, true, false));
        assert_eq!(count(true), (48, false, true));
        assert!(erased(8, 8, &[]).is_none());
    }
}
