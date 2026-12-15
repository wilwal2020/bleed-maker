//! Gradients: colours that change across a shape.

use lopdf::{Dictionary, Document, Object};

use crate::{
    func::{Bits, Function},
    read::{Matrix, Result, get, number, numbers, resolve, unsupported},
    space::{Base, ColourSpace},
};

/// How many steps along a gradient its colours are worked out for.
const STEPS: usize = 1024;
/// Most triangles a mesh may be cut into.
const MOST_TRIANGLES: usize = 4_000_000;

pub struct Shade {
    kind: Kind,
    /// From sheet pixels to the gradient's own space.
    back: Matrix,
    pub base: Base,
    /// The box it is drawn in, in its own space.
    pub bounds: Option<[f64; 4]>,
}

enum Kind {
    /// Along a line from one point to another.
    Axial { from: [f64; 2], to: [f64; 2], extend: [bool; 2], colours: Vec<[f32; 4]> },
    /// From one circle to another.
    Radial { from: [f64; 3], to: [f64; 3], extend: [bool; 2], colours: Vec<[f32; 4]> },
    /// A colour for every point of a box, worked out on a grid.
    Grid { to_domain: Matrix, domain: [f64; 4], colours: Vec<[f32; 4]> },
    /// Triangles, already in sheet pixels, with a colour at every corner. If there is a
    /// list of colours, the corners have a place in it instead.
    Mesh { triangles: Vec<[Corner; 3]>, colours: Option<Vec<[f32; 4]>> },
}

#[derive(Clone, Copy, Debug)]
struct Corner {
    x: f64,
    y: f64,
    colour: [f32; 4],
}

/// The colours of a gradient over part of the sheet.
pub enum Field<'a> {
    Worked(&'a Shade),
    /// Left, top and width of the part, and a colour for each pixel of it that has one.
    Drawn { left: usize, top: usize, width: usize, colours: Vec<Option<[u8; 4]>> },
}

impl Field<'_> {
    pub fn at(&self, x: usize, y: usize) -> Option<[f32; 4]> {
        match self {
            Self::Worked(shade) => shade.at(x as f64 + 0.5, y as f64 + 0.5),
            Self::Drawn { left, top, width, colours } => {
                let (x, y) = (x.checked_sub(*left)?, y.checked_sub(*top)?);
                if x >= *width {
                    return None;
                }
                colours.get(y * width + x)?.map(|c| c.map(f32::from))
            }
        }
    }
}

impl Shade {
    /// A gradient, placed on the sheet by `matrix`. `ink` turns the values of its kind of
    /// colour into those of the sheet.
    pub fn new(doc: &Document, object: &Object, matrix: Matrix, ink: &dyn Fn(Base, [f64; 4]) -> Result<[f32; 4]>) -> Result<Self> {
        let object = resolve(doc, object);
        let dict: &Dictionary = match object {
            Object::Dictionary(dict) => dict,
            Object::Stream(stream) => &stream.dict,
            _ => return Err(damaged()),
        };
        let space = get(doc, dict, b"ColorSpace").and_then(|s| ColourSpace::parse(doc, s));
        let space = space.ok_or_else(|| unsupported("a gradient with an unusual colour type"))?;
        let base = space.base();
        let back = matrix.inverse().ok_or_else(damaged)?;
        let function = get(doc, dict, b"Function").map(|f| Function::parse(doc, f).ok_or_else(|| unsupported("an unusual gradient")));
        let function = function.transpose()?;
        let list = |key: &[u8]| get(doc, dict, key).map(|o| numbers(doc, o));
        let colour_of = |values: &[f64]| ink(base, space.to_base(values));
        let bounds = list(b"BBox").and_then(|b| <[f64; 4]>::try_from(b).ok());
        let extend = get(doc, dict, b"Extend")
            .and_then(|e| e.as_array().ok())
            .map_or([false; 2], |e| [0, 1].map(|i| e.get(i).and_then(|o| o.as_bool().ok()).unwrap_or(false)));

        let kind = match get(doc, dict, b"ShadingType").and_then(number).unwrap_or(0.0) as i64 {
            kind @ (2 | 3) => {
                let function = function.ok_or_else(damaged)?;
                let domain = list(b"Domain").filter(|d| d.len() == 2).unwrap_or_else(|| vec![0.0, 1.0]);
                let colours = (0..STEPS)
                    .map(|i| {
                        let t = domain[0] + (domain[1] - domain[0]) * i as f64 / (STEPS - 1) as f64;
                        colour_of(&function.eval(&[t]))
                    })
                    .collect::<Result<Vec<_>>>()?;
                let coords = list(b"Coords").unwrap_or_default();
                match kind {
                    2 => {
                        let [x0, y0, x1, y1] = <[f64; 4]>::try_from(coords).map_err(|_| damaged())?;
                        Kind::Axial { from: [x0, y0], to: [x1, y1], extend, colours }
                    }
                    _ => {
                        let [x0, y0, r0, x1, y1, r1] = <[f64; 6]>::try_from(coords).map_err(|_| damaged())?;
                        Kind::Radial { from: [x0, y0, r0], to: [x1, y1, r1], extend, colours }
                    }
                }
            }
            1 => {
                let function = function.ok_or_else(damaged)?;
                let domain = list(b"Domain").and_then(|d| <[f64; 4]>::try_from(d).ok()).unwrap_or([0.0, 1.0, 0.0, 1.0]);
                let own = list(b"Matrix").and_then(|m| <[f64; 6]>::try_from(m).ok()).map_or(Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), Matrix);
                let to_domain = own.inverse().ok_or_else(damaged)?;
                let mut colours = Vec::with_capacity(GRID * GRID);
                for j in 0..GRID {
                    for i in 0..GRID {
                        let x = domain[0] + (domain[1] - domain[0]) * (i as f64 + 0.5) / GRID as f64;
                        let y = domain[2] + (domain[3] - domain[2]) * (j as f64 + 0.5) / GRID as f64;
                        colours.push(colour_of(&function.eval(&[x, y]))?);
                    }
                }
                Kind::Grid { to_domain, domain, colours }
            }
            kind @ 4..=7 => {
                let stream = object.as_stream().map_err(|_| damaged())?;
                let data = stream.decompressed_content().unwrap_or_else(|_| stream.content.clone());
                let int = |key: &[u8]| get(doc, dict, key).and_then(number).map(|n| n as u32);
                let bits = [int(b"BitsPerCoordinate"), int(b"BitsPerComponent"), int(b"BitsPerFlag")];
                let decode = list(b"Decode").ok_or_else(damaged)?;
                let count = if function.is_some() { 1 } else { space.components() };
                let layout = Layout {
                    coordinate: bits[0].filter(|b| (1..=32).contains(b)).ok_or_else(damaged)?,
                    component: bits[1].filter(|b| (1..=16).contains(b)).ok_or_else(damaged)?,
                    flag: bits[2].unwrap_or(8),
                    decode,
                    count,
                    per_row: int(b"VerticesPerRow").unwrap_or(2).max(2) as usize,
                };
                if layout.decode.len() < 4 + 2 * count {
                    return Err(damaged());
                }
                let mut triangles = mesh(kind, &data, &layout, matrix)?;
                // Without a list the colours of the corners are worked out now.
                let colours = match &function {
                    Some(function) => {
                        let (low, high) = (layout.decode[4], layout.decode[5]);
                        let steps = (0..STEPS).map(|i| {
                            let t = low + (high - low) * i as f64 / (STEPS - 1) as f64;
                            colour_of(&function.eval(&[t]))
                        });
                        for corner in triangles.iter_mut().flatten() {
                            let t = (f64::from(corner.colour[0]) - low) / (high - low).max(1e-12);
                            corner.colour[0] = (t.clamp(0.0, 1.0) * (STEPS - 1) as f64) as f32;
                        }
                        Some(steps.collect::<Result<Vec<_>>>()?)
                    }
                    None => {
                        for corner in triangles.iter_mut().flatten() {
                            let values: Vec<f64> = corner.colour[..count.min(4)].iter().map(|&v| f64::from(v)).collect();
                            corner.colour = colour_of(&values)?;
                        }
                        None
                    }
                };
                Kind::Mesh { triangles, colours }
            }
            _ => return Err(unsupported("an unusual gradient")),
        };
        Ok(Self { kind, back, base, bounds })
    }

    /// The colour at a point of the sheet, if it has one there.
    fn at(&self, x: f64, y: f64) -> Option<[f32; 4]> {
        let (u, v) = self.back.apply(x, y);
        let pick = |colours: &[[f32; 4]], s: f64| colours[((s.clamp(0.0, 1.0) * (STEPS - 1) as f64) + 0.5) as usize];
        match &self.kind {
            Kind::Axial { from, to, extend, colours } => {
                let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
                let long = dx * dx + dy * dy;
                let s = if long == 0.0 { 0.0 } else { ((u - from[0]) * dx + (v - from[1]) * dy) / long };
                if s < 0.0 && !extend[0] || s > 1.0 && !extend[1] {
                    return None;
                }
                Some(pick(colours, s))
            }
            Kind::Radial { from, to, extend, colours } => {
                let s = radial(*from, *to, u, v, *extend)?;
                Some(pick(colours, s))
            }
            Kind::Grid { to_domain, domain, colours } => {
                let (x, y) = to_domain.apply(u, v);
                let (i, j) = ((x - domain[0]) / (domain[1] - domain[0]), (y - domain[2]) / (domain[3] - domain[2]));
                if !(0.0..=1.0).contains(&i) || !(0.0..=1.0).contains(&j) {
                    return None;
                }
                let at = |s: f64| ((s * GRID as f64) as usize).min(GRID - 1);
                Some(colours[at(j) * GRID + at(i)])
            }
            Kind::Mesh { .. } => None,
        }
    }

    /// Its colours over a part of the sheet: left, top, right and bottom.
    pub fn field(&self, [left, top, right, bottom]: [usize; 4]) -> Field<'_> {
        let Kind::Mesh { triangles, colours: list } = &self.kind else { return Field::Worked(self) };
        let width = right.saturating_sub(left);
        let mut colours = vec![None; width * bottom.saturating_sub(top)];
        for triangle in triangles {
            fill_triangle(triangle, [left, top, right, bottom], &mut colours, list.as_deref());
        }
        Field::Drawn { left, top, width, colours }
    }
}

/// Points per side of the grid of a gradient that is worked out for every point.
const GRID: usize = 256;

fn damaged() -> String {
    "Can't read a gradient in this PDF".into()
}

/// How far between the two circles a point is, choosing the largest circle that goes
/// through it.
fn radial(from: [f64; 3], to: [f64; 3], u: f64, v: f64, extend: [bool; 2]) -> Option<f64> {
    let (cx, cy, dr) = (to[0] - from[0], to[1] - from[1], to[2] - from[2]);
    let (px, py) = (u - from[0], v - from[1]);
    let a = cx * cx + cy * cy - dr * dr;
    let b = px * cx + py * cy + from[2] * dr;
    let c = px * px + py * py - from[2] * from[2];
    let fits = |s: f64| {
        from[2] + s * dr >= 0.0 && (s >= 0.0 || extend[0]) && (s <= 1.0 || extend[1])
    };
    if a.abs() < 1e-9 {
        if b.abs() < 1e-12 {
            return None;
        }
        let s = c / (2.0 * b);
        return fits(s).then_some(s);
    }
    let discriminant = b * b - a * c;
    if discriminant < 0.0 {
        return None;
    }
    let root = discriminant.sqrt();
    let (one, other) = ((b + root) / a, (b - root) / a);
    let (big, small) = if one > other { (one, other) } else { (other, one) };
    [big, small].into_iter().find(|&s| fits(s))
}

struct Layout {
    coordinate: u32,
    component: u32,
    flag: u32,
    decode: Vec<f64>,
    count: usize,
    per_row: usize,
}

impl Layout {
    fn point(&self, bits: &mut Bits) -> Option<(f64, f64)> {
        let most = ((1u64 << self.coordinate) - 1) as f64;
        let x = bits.take(self.coordinate)? as f64 / most;
        let y = bits.take(self.coordinate)? as f64 / most;
        let d = &self.decode;
        Some((d[0] + x * (d[1] - d[0]), d[2] + y * (d[3] - d[2])))
    }

    fn colour(&self, bits: &mut Bits) -> Option<[f32; 4]> {
        let most = ((1u64 << self.component) - 1) as f64;
        let mut colour = [0.0; 4];
        for i in 0..self.count {
            let value = bits.take(self.component)? as f64 / most;
            let (low, high) = (self.decode[4 + 2 * i], self.decode[5 + 2 * i]);
            if i < 4 {
                colour[i] = (low + value * (high - low)) as f32;
            }
        }
        Some(colour)
    }
}

/// The triangles of a mesh gradient, in sheet pixels.
fn mesh(kind: i64, data: &[u8], layout: &Layout, matrix: Matrix) -> Result<Vec<[Corner; 3]>> {
    let mut bits = Bits::new(data);
    let place = |(x, y): (f64, f64), colour| {
        let (x, y) = matrix.apply(x, y);
        Corner { x, y, colour }
    };
    let mut triangles = Vec::new();
    match kind {
        4 => {
            let mut last: Vec<Corner> = Vec::new();
            while !bits.is_done() && triangles.len() < MOST_TRIANGLES {
                let Some(flag) = bits.take(layout.flag) else { break };
                let (Some(point), Some(colour)) = (layout.point(&mut bits), layout.colour(&mut bits)) else { break };
                bits.align();
                let corner = place(point, colour);
                match flag {
                    0 => {
                        last = vec![corner];
                        // The next two finish it.
                        for _ in 0..2 {
                            let _ = bits.take(layout.flag);
                            let (Some(point), Some(colour)) = (layout.point(&mut bits), layout.colour(&mut bits)) else { break };
                            bits.align();
                            last.push(place(point, colour));
                        }
                        if last.len() == 3 {
                            triangles.push([last[0], last[1], last[2]]);
                        }
                    }
                    1 | 2 if last.len() == 3 => {
                        let kept = if flag == 1 { [last[1], last[2]] } else { [last[0], last[2]] };
                        last = vec![kept[0], kept[1], corner];
                        triangles.push([kept[0], kept[1], corner]);
                    }
                    _ => break,
                }
            }
        }
        5 => {
            let mut rows: Vec<Vec<Corner>> = Vec::new();
            'rows: while !bits.is_done() {
                let mut row = Vec::with_capacity(layout.per_row);
                for _ in 0..layout.per_row {
                    let (Some(point), Some(colour)) = (layout.point(&mut bits), layout.colour(&mut bits)) else { break 'rows };
                    row.push(place(point, colour));
                }
                if let Some(above) = rows.last() {
                    for i in 0..layout.per_row - 1 {
                        triangles.push([above[i], above[i + 1], row[i]]);
                        triangles.push([above[i + 1], row[i + 1], row[i]]);
                    }
                }
                rows.push(row);
                if triangles.len() > MOST_TRIANGLES {
                    break;
                }
            }
        }
        _ => {
            // The twelve points around the edge, and the colours at its corners.
            let mut last: Option<([(f64, f64); 12], [[f32; 4]; 4])> = None;
            while !bits.is_done() && triangles.len() < MOST_TRIANGLES {
                let Some(flag) = bits.take(layout.flag) else { break };
                let mut edge = [(0.0, 0.0); 12];
                let mut colours = [[0.0; 4]; 4];
                let (new_points, new_colours) = match (flag, &last) {
                    (0, _) => (0, 0),
                    (1..=3, Some((old, old_colours))) => {
                        // The side it shares with the one before.
                        let start = 3 * flag as usize;
                        for i in 0..4 {
                            edge[i] = old[(start + i) % 12];
                        }
                        colours[0] = old_colours[flag as usize];
                        colours[1] = old_colours[(flag as usize + 1) % 4];
                        (4, 2)
                    }
                    _ => break,
                };
                let mut complete = true;
                for point in &mut edge[new_points..] {
                    match layout.point(&mut bits) {
                        Some(p) => *point = p,
                        None => complete = false,
                    }
                }
                // The points inside a tensor patch.
                if kind == 7 {
                    for _ in 0..4 {
                        complete &= layout.point(&mut bits).is_some();
                    }
                }
                for colour in &mut colours[new_colours..] {
                    match layout.colour(&mut bits) {
                        Some(c) => *colour = c,
                        None => complete = false,
                    }
                }
                bits.align();
                if !complete {
                    break;
                }
                patch(&edge, &colours, matrix, &mut triangles);
                last = Some((edge, colours));
            }
        }
    }
    Ok(triangles)
}

/// Cuts a patch into small triangles.
fn patch(edge: &[(f64, f64); 12], colours: &[[f32; 4]; 4], matrix: Matrix, triangles: &mut Vec<[Corner; 3]>) {
    let curve = |p: [(f64, f64); 4], t: f64| {
        let s = 1.0 - t;
        let (a, b, c, d) = (s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t);
        (a * p[0].0 + b * p[1].0 + c * p[2].0 + d * p[3].0, a * p[0].1 + b * p[1].1 + c * p[2].1 + d * p[3].1)
    };
    // Going round: up the left, along the top, down the right and back along the bottom.
    let left = [edge[0], edge[1], edge[2], edge[3]];
    let top = [edge[3], edge[4], edge[5], edge[6]];
    let right = [edge[9], edge[8], edge[7], edge[6]];
    let bottom = [edge[0], edge[11], edge[10], edge[9]];
    let surface = |u: f64, v: f64| {
        let (b, t, l, r) = (curve(bottom, u), curve(top, u), curve(left, v), curve(right, v));
        let corners = [edge[0], edge[3], edge[6], edge[9]];
        let x = (1.0 - v) * b.0 + v * t.0 + (1.0 - u) * l.0 + u * r.0
            - ((1.0 - u) * (1.0 - v) * corners[0].0 + (1.0 - u) * v * corners[1].0 + u * v * corners[2].0 + u * (1.0 - v) * corners[3].0);
        let y = (1.0 - v) * b.1 + v * t.1 + (1.0 - u) * l.1 + u * r.1
            - ((1.0 - u) * (1.0 - v) * corners[0].1 + (1.0 - u) * v * corners[1].1 + u * v * corners[2].1 + u * (1.0 - v) * corners[3].1);
        matrix.apply(x, y)
    };
    // Colours at the corners: bottom left, top left, top right, bottom right.
    let colour = |u: f32, v: f32| {
        let [a, b, c, d] = colours;
        std::array::from_fn(|i| (1.0 - u) * (1.0 - v) * a[i] + (1.0 - u) * v * b[i] + u * v * c[i] + u * (1.0 - v) * d[i])
    };
    // Enough steps that each is a few pixels at most.
    let size = edge.iter().map(|&(x, y)| matrix.apply(x, y)).fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, (x, y)| {
        [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
    });
    let steps = ((size[2] - size[0]).max(size[3] - size[1]) / 4.0).clamp(1.0, 64.0) as usize;
    let at = |i: usize, j: usize| {
        let (u, v) = (i as f64 / steps as f64, j as f64 / steps as f64);
        let (x, y) = surface(u, v);
        Corner { x, y, colour: colour(u as f32, v as f32) }
    };
    for j in 0..steps {
        for i in 0..steps {
            let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
            triangles.push([a, b, c]);
            triangles.push([a, c, d]);
        }
    }
}

/// Paints a triangle into the colours of a part of the sheet, blending the colours of its
/// corners. Pixels whose middle is inside belong to it.
fn fill_triangle(t: &[Corner; 3], [left, top, right, bottom]: [usize; 4], colours: &mut [Option<[u8; 4]>], list: Option<&[[f32; 4]]>) {
    let width = right - left;
    let low_x = t.iter().map(|c| c.x).fold(f64::MAX, f64::min).floor().max(left as f64) as usize;
    let high_x = (t.iter().map(|c| c.x).fold(f64::MIN, f64::max).ceil().max(0.0) as usize).min(right);
    let low_y = t.iter().map(|c| c.y).fold(f64::MAX, f64::min).floor().max(top as f64) as usize;
    let high_y = (t.iter().map(|c| c.y).fold(f64::MIN, f64::max).ceil().max(0.0) as usize).min(bottom);
    let [a, b, c] = t;
    let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
    if area.abs() < 1e-12 {
        return;
    }
    for y in low_y..high_y {
        for x in low_x..high_x {
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            let wa = ((b.x - px) * (c.y - py) - (c.x - px) * (b.y - py)) / area;
            let wb = ((c.x - px) * (a.y - py) - (a.x - px) * (c.y - py)) / area;
            let wc = 1.0 - wa - wb;
            if wa < -1e-9 || wb < -1e-9 || wc < -1e-9 {
                continue;
            }
            let (wa, wb, wc) = (wa as f32, wb as f32, wc as f32);
            let mixed: [f32; 4] = std::array::from_fn(|i| wa * a.colour[i] + wb * b.colour[i] + wc * c.colour[i]);
            let colour = match list {
                Some(list) => list[(mixed[0].round().max(0.0) as usize).min(list.len() - 1)],
                None => mixed,
            };
            colours[(y - top) * width + x - left] = Some(colour.map(|v| (v + 0.5).clamp(0.0, 255.0) as u8));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_on_a_circle_between_two_finds_its_place() {
        // From a dot to a circle of 10 around the same middle.
        let s = radial([0.0, 0.0, 0.0], [0.0, 0.0, 10.0], 5.0, 0.0, [false; 2]).unwrap();
        assert!((s - 0.5).abs() < 1e-9);
        assert!(radial([0.0, 0.0, 0.0], [0.0, 0.0, 10.0], 15.0, 0.0, [false; 2]).is_none());
        assert!((radial([0.0, 0.0, 0.0], [0.0, 0.0, 10.0], 15.0, 0.0, [false, true]).unwrap() - 1.5).abs() < 1e-9);
    }

    #[test]
    fn a_patch_covers_its_square_with_mixed_colours() {
        // A square of 10 with straight sides, the colours of its corners going from 0 to 3.
        let edge = [(0.0, 0.0), (0.0, 3.3), (0.0, 6.7), (0.0, 10.0), (3.3, 10.0), (6.7, 10.0), (10.0, 10.0), (10.0, 6.7), (10.0, 3.3), (10.0, 0.0), (6.7, 0.0), (3.3, 0.0)];
        let colours = [[0.0; 4], [100.0; 4], [200.0; 4], [250.0; 4]];
        let mut triangles = Vec::new();
        patch(&edge, &colours, Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), &mut triangles);
        let mut field = vec![None; 100];
        triangles.iter().for_each(|t| fill_triangle(t, [0, 0, 10, 10], &mut field, None));
        // Near the corner with colour 0, and near the opposite one.
        assert!(field[0].unwrap()[0] < 30 && field[99].unwrap()[0] > 170, "{:?} {:?}", field[0], field[99]);
        assert!(field.iter().all(Option::is_some));
    }
}
