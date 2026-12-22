//! Reduces an image to a few flat colours.
//!
//! 1. Give every pixel on a blurry edge the colour of the side it belongs to,
//!    and remember how far across the edge it is.
//! 2. Group what is left into at most 48 fine colours.
//! 3. Join those two at a time until the wanted number is left. Colours that
//!    flow into each other are joined first, as they are one colour with shading.

use rayon::prelude::*;

/// Colour as lightness, green-red and blue-yellow, where equal distances look
/// equally different (Oklab).
pub type Lab = [f32; 3];

/// Number for pixels that were see-through from the start.
pub const EMPTY: u8 = 255;
/// Most colours to start from. Sets of them fit in the bits of a `u64`.
const FINE: usize = 48;

/// Colour change per pixel from which something is an edge.
const EDGE: f32 = 0.018;
/// Colour difference between the two sides of a real edge.
const CONTRAST: f32 = 0.07;
/// Longest way to look for the end of a blurry edge, in pixels.
const FAR: usize = 10;
/// Neighbours closer than this in colour are smoothed together.
const ALIKE: f32 = 0.05;

pub struct Image {
    pub width: usize,
    pub height: usize,
    /// Red, green, blue and opacity.
    pub pixels: Vec<[u8; 4]>,
}

/// An image with its fine colours worked out.
pub struct Colours {
    /// The fine colour of every pixel, and of what is across the nearest edge.
    pub own: Vec<u8>,
    pub other: Vec<u8>,
    /// How much of the pixel is its own colour, 128 to 255.
    pub share: Vec<u8>,
    /// Average and number of pixels of each fine colour.
    pub fine: Vec<(Lab, f32)>,
    /// Which to join, in order. The second goes into the first.
    joins: Vec<(u8, u8)>,
    /// The number of colours that seems right.
    pub suggested: usize,
}

/// Colour times opacity, and opacity. Edges against see-through parts are then
/// just like any other edge.
type Mixed = [f32; 4];

fn minus(a: Mixed, b: Mixed) -> Mixed {
    std::array::from_fn(|i| a[i] - b[i])
}

fn dot(a: Mixed, b: Mixed) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn size(a: Mixed) -> f32 {
    dot(a, a).sqrt()
}

fn apart(a: Lab, b: Lab) -> f32 {
    a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum()
}

impl Colours {
    pub fn new(image: &Image) -> Self {
        let (w, h) = (image.width, image.height);
        let mixed = mix(image);
        let (own, edges) = settle_edges(&mixed, w, h);
        drop(mixed);
        let clean = smooth(&own, w, h);
        drop(own);

        let (fine, table) = fine_colours(&clean, &edges);
        let number = |colour: Mixed| if colour[3] < 0.5 { EMPTY } else { table[cell(plain(colour))] };
        let own: Vec<u8> = clean.par_iter().map(|&c| number(c)).collect();
        let other: Vec<u8> = edges.par_iter().map(|e| number(e.other)).collect();
        let share = edges.par_iter().map(|e| (e.share * 255.0 + 0.5) as u8).collect();
        let (joins, suggested) = plan_joins(&fine, &own, &clean, w);
        Self { own, other, share, fine, joins, suggested }
    }

    /// The sets of fine colours that make up each of `count` colours.
    pub fn sets(&self, count: usize) -> Vec<u64> {
        let mut sets: Vec<u64> = (0..self.fine.len()).map(|i| 1 << i).collect();
        let joins = self.fine.len().saturating_sub(count.max(1));
        for &(to, from) in &self.joins[..joins.min(self.joins.len())] {
            sets[to as usize] |= std::mem::take(&mut sets[from as usize]);
        }
        sets.retain(|&set| set != 0);
        sets
    }

    /// Average colour and number of pixels of a set of fine colours.
    pub fn average(&self, set: u64) -> (Lab, f32) {
        let (mut sum, mut total) = ([0.0; 3], 0.0);
        for (i, (lab, weight)) in self.fine.iter().enumerate() {
            if set >> i & 1 == 1 {
                total += weight;
                for (s, v) in sum.iter_mut().zip(lab) {
                    *s += v * weight;
                }
            }
        }
        (sum.map(|s| s / total.max(1e-6)), total)
    }
}

// --------------------------------------------------------------------- colour

fn straighten(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn mix_lab(r: f32, g: f32, b: f32) -> Lab {
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn mix(image: &Image) -> Vec<Mixed> {
    let light: [f32; 256] = std::array::from_fn(|v| straighten(v as f32 / 255.0));
    let mix = |[r, g, b, opacity]: [u8; 4]| {
        let part = f32::from(opacity) / 255.0;
        let [l, a, b] = mix_lab(light[r as usize], light[g as usize], light[b as usize]);
        [l * part, a * part, b * part, part]
    };
    let mut out = vec![[0.0; 4]; image.pixels.len()];
    out.par_chunks_mut(1024).zip(image.pixels.par_chunks(1024)).for_each(|(out, pixels)| {
        // Neighbours are often the same.
        let mut last = (pixels[0], mix(pixels[0]));
        for (out, &pixel) in out.iter_mut().zip(pixels) {
            if last.0 != pixel {
                last = (pixel, mix(pixel));
            }
            *out = last.1;
        }
    });
    out
}

fn plain([l, a, b, opacity]: Mixed) -> Lab {
    [l, a, b].map(|v| v / opacity.max(1e-3))
}

// ---------------------------------------------------------------------- edges

#[derive(Clone, Copy)]
struct Edge {
    other: Mixed,
    share: f32,
    /// Not on an edge, so its colour can be trusted.
    flat: bool,
}

/// For every pixel the colour of the side of the edge it is on, and the rest.
fn settle_edges(mixed: &[Mixed], w: usize, h: usize) -> (Vec<Mixed>, Vec<Edge>) {
    let at = |x: isize, y: isize| {
        mixed[y.clamp(0, h as isize - 1) as usize * w + x.clamp(0, w as isize - 1) as usize]
    };
    let between = |x: f32, y: f32| -> Mixed {
        let (left, top) = (x.floor(), y.floor());
        let (part_x, part_y) = (x - left, y - top);
        let (x, y) = (left as isize, top as isize);
        let four = [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
        std::array::from_fn(|i| {
            (four[0][i] * (1.0 - part_x) + four[1][i] * part_x) * (1.0 - part_y)
                + (four[2][i] * (1.0 - part_x) + four[3][i] * part_x) * part_y
        })
    };
    let (mut own, mut edges) = (Vec::new(), Vec::new());
    (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (x, y) = ((i % w) as isize, (i / w) as isize);
            let me = mixed[i];
            let still = (me, Edge { other: me, share: 1.0, flat: true });
            let across = minus(at(x + 1, y), at(x - 1, y));
            let down = minus(at(x, y + 1), at(x, y - 1));
            let (xx, xy, yy) = (dot(across, across), dot(across, down), dot(down, down));
            if xx + yy < EDGE * EDGE * 4.0 {
                return still;
            }
            // The direction in which the colour changes the most.
            let angle = (2.0 * xy).atan2(xx - yy) / 2.0;
            let (dx, dy) = (angle.cos(), angle.sin());
            let along: Mixed = std::array::from_fn(|i| across[i] * dx + down[i] * dy);
            let strength = size(along);
            if strength < EDGE * 2.0 {
                return still;
            }
            let along = along.map(|v| v / strength);

            // Follow the change both ways until it stops.
            let least = (strength * 0.06).max(0.006);
            let end = |way: f32| {
                let mut last = me;
                for step in 1..=FAR {
                    let far = way * step as f32;
                    let next = between(x as f32 + dx * far, y as f32 + dy * far);
                    if dot(minus(next, last), along) * way < least {
                        break;
                    }
                    last = next;
                }
                last
            };
            let (a, b) = (end(-1.0), end(1.0));
            let whole = minus(b, a);
            let length = size(whole);
            if length < CONTRAST {
                return still;
            }
            let part = (dot(minus(me, a), whole) / (length * length)).clamp(0.0, 1.0);
            let flat = false;
            if part < 0.5 {
                (a, Edge { other: b, share: 1.0 - part, flat })
            } else {
                (b, Edge { other: a, share: part, flat })
            }
        })
        .unzip_into_vecs(&mut own, &mut edges);
    (own, edges)
}

/// Averages every pixel with similar ones around it, which removes noise.
fn smooth(colours: &[Mixed], w: usize, h: usize) -> Vec<Mixed> {
    /// Rows and pixels that are done together.
    const ROWS: usize = 16;
    const MANY: usize = 8;
    const REACH: usize = 2;
    let long = w.next_multiple_of(MANY) + 2 * REACH;
    let mut out = vec![[0.0; 4]; colours.len()];
    out.par_chunks_mut(ROWS * w).enumerate().for_each_init(Vec::new, |planes: &mut Vec<[f32; 4]>, (band, out)| {
        // These rows and those around them, with something around those that is like nothing.
        let (from, count) = (band * ROWS, out.len() / w);
        planes.clear();
        planes.resize((count + 2 * REACH) * long, [f32::NAN; 4]);
        for (i, row) in planes.chunks_exact_mut(long).enumerate() {
            if let Some(y) = (from + i).checked_sub(REACH).filter(|&y| y < h) {
                row[REACH..REACH + w].copy_from_slice(&colours[y * w..][..w]);
            }
        }
        let take = |at: usize| -> [[f32; MANY]; 4] {
            let pixels: &[[f32; 4]; MANY] = planes[at..at + MANY].try_into().expect("this many");
            std::array::from_fn(|i| std::array::from_fn(|x| pixels[x][i]))
        };
        for (i, row) in out.chunks_exact_mut(w).enumerate() {
            for (part, out) in row.chunks_mut(MANY).enumerate() {
                let at = (i + REACH) * long + REACH + part * MANY;
                let me = take(at);
                let (mut sum, mut total) = ([[0.0_f32; MANY]; 4], [0.0_f32; MANY]);
                for row in 0..2 * REACH + 1 {
                    for column in 0..2 * REACH + 1 {
                        let near = take(at + row * long + column - REACH * long - REACH);
                        for x in 0..MANY {
                            let off = |i: usize| (near[i][x] - me[i][x]) * (near[i][x] - me[i][x]);
                            let alike = off(0) + off(1) + off(2) + off(3) < ALIKE * ALIKE;
                            total[x] += if alike { 1.0 } else { 0.0 };
                            for i in 0..4 {
                                sum[i][x] += if alike { near[i][x] } else { 0.0 };
                            }
                        }
                    }
                }
                for (x, out) in out.iter_mut().enumerate() {
                    *out = std::array::from_fn(|i| sum[i][x] / total[x]);
                }
            }
        }
    });
    out
}

// --------------------------------------------------------------- fine colours

/// Colours are counted in small boxes, this many along each side.
const CELLS: usize = 40;

fn cell(lab: Lab) -> usize {
    let part = |v: f32| ((v * CELLS as f32) as usize).min(CELLS - 1);
    let [l, a, b] = [lab[0], lab[1] / 0.8 + 0.5, lab[2] / 0.8 + 0.5].map(|v| part(v.clamp(0.0, 1.0)));
    (l * CELLS + a) * CELLS + b
}

/// Finds the fine colours, and which of them each box of colours belongs to.
fn fine_colours(clean: &[Mixed], edges: &[Edge]) -> (Vec<(Lab, f32)>, Vec<u8>) {
    let count = |pixels: &[Mixed], edges: &[Edge]| {
        let mut boxes = vec![([0.0_f64; 3], 0.0_f64); CELLS * CELLS * CELLS];
        for (&colour, edge) in pixels.iter().zip(edges) {
            if colour[3] < 0.5 {
                continue;
            }
            let lab = plain(colour);
            let (sum, total) = &mut boxes[cell(lab)];
            // Thin lines have no flat part, so their middle counts as well.
            let weight = if edge.flat { 1.0 } else if edge.share > 0.9 { 0.4 } else { 0.02 };
            *total += weight;
            for (s, v) in sum.iter_mut().zip(lab) {
                *s += f64::from(v) * weight;
            }
        }
        boxes
    };
    let piece = clean.len().div_ceil(rayon::current_num_threads().min(8)).max(1);
    let boxes = clean
        .par_chunks(piece)
        .zip(edges.par_chunks(piece))
        .map(|(c, e)| count(c, e))
        .reduce_with(|mut a, b| {
            for ((s, t), (s2, t2)) in a.iter_mut().zip(b) {
                *t += t2;
                s.iter_mut().zip(s2).for_each(|(s, v)| *s += v);
            }
            a
        })
        .unwrap_or_default();
    let used: Vec<(Lab, f32)> = boxes
        .iter()
        .filter(|(_, total)| *total > 0.0)
        .map(|(sum, total)| (sum.map(|s| (s / total) as f32), *total as f32))
        .collect();
    if used.is_empty() {
        return (Vec::new(), vec![EMPTY; CELLS * CELLS * CELLS]);
    }

    // Start with the most common colour, then keep adding the one that is
    // furthest from all the others, counting common ones for more.
    let first = used.iter().max_by(|a, b| a.1.total_cmp(&b.1)).expect("not empty").0;
    let mut centres = vec![first];
    let mut far: Vec<f32> = used.iter().map(|&(lab, _)| apart(lab, first)).collect();
    while centres.len() < FINE {
        let value = |i: usize| far[i] * used[i].1.sqrt();
        let best = (0..used.len()).max_by(|&a, &b| value(a).total_cmp(&value(b))).expect("not empty");
        if far[best] < 0.02 * 0.02 {
            break;
        }
        centres.push(used[best].0);
        for (far, &(lab, _)) in far.iter_mut().zip(&used) {
            *far = far.min(apart(lab, used[best].0));
        }
    }
    let nearest = |centres: &[Lab], lab: Lab| -> usize {
        let closer = |&a: &usize, &b: &usize| apart(centres[a], lab).total_cmp(&apart(centres[b], lab));
        (0..centres.len()).min_by(closer).expect("there is a colour")
    };
    let mut fine = Vec::new();
    for _ in 0..12 {
        let mut sums = vec![([0.0_f32; 3], 0.0_f32); centres.len()];
        for &(lab, weight) in &used {
            let (sum, total) = &mut sums[nearest(&centres, lab)];
            *total += weight;
            sum.iter_mut().zip(lab).for_each(|(s, v)| *s += v * weight);
        }
        sums.retain(|(_, total)| *total > 0.0);
        fine = sums.into_iter().map(|(sum, total)| (sum.map(|s| s / total), total)).collect();
        centres = fine.iter().map(|&(lab, _): &(Lab, f32)| lab).collect();
    }

    let middle = |i: usize| {
        let part = |v: usize| (v as f32 + 0.5) / CELLS as f32;
        [part(i / CELLS / CELLS), (part(i / CELLS % CELLS) - 0.5) * 0.8, (part(i % CELLS) - 0.5) * 0.8]
    };
    let table = (0..boxes.len())
        .into_par_iter()
        .map(|i| {
            let (sum, total) = boxes[i];
            let lab = if total > 0.0 { sum.map(|s| (s / total) as f32) } else { middle(i) };
            nearest(&centres, lab) as u8
        })
        .collect();
    (fine, table)
}

// -------------------------------------------------------------------- joining

/// Works out the order in which to join the fine colours, and how many colours
/// are left when the next join would be between clearly different ones.
fn plan_joins(fine: &[(Lab, f32)], own: &[u8], clean: &[Mixed], w: usize) -> (Vec<(u8, u8)>, usize) {
    let n = fine.len();
    // How often each two colours are neighbours, and how often without a step
    // in colour between them.
    let empty = || vec![[0.0_f32; 2]; n * n];
    let mut near = own
        .par_chunks(w * 64)
        .enumerate()
        .fold(empty, |mut near, (band, rows)| {
            let start = band * w * 64;
            for (i, &a) in rows.iter().enumerate() {
                let i = start + i;
                let beside = [((i + 1) % w != 0).then_some(i + 1), Some(i + w).filter(|&j| j < own.len())];
                for j in beside.into_iter().flatten() {
                    let b = own[j];
                    if a == b || a == EMPTY || b == EMPTY {
                        continue;
                    }
                    let off = minus(clean[i], clean[j]);
                    let soft = f32::from(u8::from(dot(off, off) < ALIKE * ALIKE));
                    for at in [a as usize * n + b as usize, b as usize * n + a as usize] {
                        near[at][0] += 1.0;
                        near[at][1] += soft;
                    }
                }
            }
            near
        })
        .reduce(empty, |mut a, b| {
            a.iter_mut().zip(b).for_each(|(a, b)| *a = [a[0] + b[0], a[1] + b[1]]);
            a
        });

    let all: f32 = fine.iter().map(|f| f.1).sum();
    let mut groups: Vec<Option<(Lab, f32)>> = fine.iter().copied().map(Some).collect();
    let mut joins = Vec::new();
    let mut costs = Vec::new();
    for _ in 1..n {
        let mut best = (f32::MAX, 0, 0);
        for a in 0..n {
            let Some((lab_a, size_a)) = groups[a] else { continue };
            for b in a + 1..n {
                let Some((lab_b, size_b)) = groups[b] else { continue };
                let [touching, soft] = near[a * n + b];
                // Shading flows into its neighbour along most of their border.
                let flows = if touching > 8.0 { soft / touching } else { 0.0 };
                let smaller = size_a.min(size_b) / all;
                let cost = apart(lab_a, lab_b).sqrt() * smaller.max(2e-5).powf(0.25) * (1.0 - 0.75 * flows);
                if cost < best.0 {
                    best = (cost, a, b);
                }
            }
        }
        let (cost, a, b) = best;
        let (Some((lab_a, size_a)), Some((lab_b, size_b))) = (groups[a], groups[b]) else { break };
        // The larger one stays.
        let (to, from) = if size_a >= size_b { (a, b) } else { (b, a) };
        let total = size_a + size_b;
        let lab = std::array::from_fn(|i| (lab_a[i] * size_a + lab_b[i] * size_b) / total);
        (groups[to], groups[from]) = (Some((lab, total)), None);
        for other in 0..n {
            let [x, y] = near[from * n + other];
            for at in [to * n + other, other * n + to] {
                near[at] = [near[at][0] + x, near[at][1] + y];
            }
        }
        joins.push((to as u8, from as u8));
        costs.push(cost);
    }
    let cheap = costs.iter().rposition(|&cost| cost < 0.045).map_or(0, |i| i + 1);
    (joins, n.saturating_sub(cheap).clamp(1, 16))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Set COLOURS_IN (separated by |), COLOURS_OUT and COLOURS_COUNTS to look at real images.
    #[test]
    #[ignore = "needs real images"]
    fn real_images() {
        for file in std::env::var("COLOURS_IN").unwrap().split('|') {
            let image = image::open(file).unwrap().to_rgba8();
            let (width, height) = (image.width() as usize, image.height() as usize);
            let image = Image { width, height, pixels: image.as_raw().as_chunks().0.to_vec() };
            let start = std::time::Instant::now();
            let colours = Colours::new(&image);
            println!("{file} {width}x{height}: {:.0?}, {} fine, suggested {}", start.elapsed(), colours.fine.len(), colours.suggested);
            let name = std::path::Path::new(file).file_stem().unwrap().to_string_lossy().into_owned();
            let counts = std::env::var("COLOURS_COUNTS").unwrap_or_default();
            for count in counts.split(',').filter_map(|c| c.parse().ok()).chain([colours.suggested]) {
                let sets = colours.sets(count);
                let rgb = |&set: &u64| crate::vector::to_rgb(colours.average(set).0).map(|v| (v * 255.0) as u8);
                let rgb: Vec<[u8; 3]> = sets.iter().map(rgb).collect();
                let pixels: Vec<u8> = colours
                    .own
                    .iter()
                    .flat_map(|&own| match sets.iter().position(|set| own != EMPTY && set >> own & 1 == 1) {
                        Some(i) => rgb[i],
                        None => [0, 160, 255],
                    })
                    .collect();
                let to = format!("{}/{name}-{}.png", std::env::var("COLOURS_OUT").unwrap(), if count == colours.suggested { "auto".into() } else { count.to_string() });
                image::save_buffer(to, &pixels, width as u32, height as u32, image::ColorType::Rgb8).unwrap();
            }
        }
    }
}
