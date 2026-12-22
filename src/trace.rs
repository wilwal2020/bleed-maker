//! Turns the outline of the artwork into a path of smooth curves.
//!
//! 1. Follow the edge, placed between pixels by how see-through they are.
//! 2. Find the corners and put them where the two sides would meet.
//! 3. Between corners, use as few curves as possible while every point of the
//!    edge stays within a small distance of the path.

use std::cell::RefCell;

use rayon::prelude::*;

use crate::{even::ByNumber, sheet::Sheet};

/// Opacity where the edge is, halfway between empty and solid.
const EDGE: f64 = 127.5;
/// Pieces and holes smaller than this many square pixels are specks.
const SPECK: f64 = 3.0;
/// How far the path may be from a clean edge, in pixels. One is 0.085 mm.
const CLOSE: f64 = 0.25;
/// Extra room on jagged edges, per pixel of jaggedness, and the most in total.
const JAGGED: f64 = 1.6;
const FURTHEST: f64 = 0.75;
/// Pieces shorter than this many pixels are merged with a neighbour if the path
/// stays within this many times the usual distance.
const SHORT: f64 = 3.0;
const SHORT_ROOM: f64 = 1.5;
/// Corners: how far to look along both sides, and how sharp the turn must be.
const ARM: f64 = 6.0;
const SHARP: f64 = 0.65; // radians, 37 degrees
/// In an enlarged picture the arms are longer by the enlargement to this power.
const ARM_GROWS: f64 = 0.75;
/// Where sides meet only this far from the corner, the corner is moved there. In
/// enlarged pictures it may be further, as they are rounded over more pixels.
const MEETS: f64 = 1.2;
const ROUNDING: f64 = 0.6;
/// The edge next to a corner that was moved is left alone this far, as a share of how
/// far the corner was moved.
const ROUNDED: f64 = 2.5;
/// How far along the edge to look for its direction.
const DIRECTION: f64 = 9.0;
/// Looks further than that where the edge is this jagged.
const STEPPED: f64 = 0.12;

/// Holes in a mask narrower than this many pixels are filled: 0.5 mm. Thinner gaps
/// between parts of a picture can't be printed as holes in the underbase, and only
/// leave specks and slivers in it.
const NARROWEST_HOLE: f64 = 6.0;

/// Round shapes shorter than this all the way round are small dots.
const DOT: f64 = 100.0;

/// How many points are worth another thread.
const MANY: usize = 256;

pub type Point = [f64; 2];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Line(Point),
    Curve(Point, Point, Point),
}

/// A closed shape, in sheet pixels from the top left. Holes are shapes as well.
#[derive(Clone, Debug)]
pub struct Shape {
    pub start: Point,
    pub segments: Vec<Segment>,
}

/// The outline of the artwork for a mask: as `trace`, without the narrow holes.
pub fn trace_mask(sheet: &Sheet) -> Vec<Shape> {
    without_narrow_holes(trace(sheet))
}

/// Leaves out holes that are narrower than `NARROWEST_HOLE` everywhere, and whatever is
/// inside them.
fn without_narrow_holes(shapes: Vec<Shape>) -> Vec<Shape> {
    let areas: Vec<f64> = shapes.iter().map(signed_area).collect();
    // The largest is never a hole, so holes go the other way round.
    let Some(&outer) = areas.iter().max_by(|a, b| a.abs().total_cmp(&b.abs())) else { return shapes };
    let filled: Vec<([f32; 4], f64)> = shapes
        .par_iter()
        .zip(&areas)
        .filter(|(_, area)| area.signum() != outer.signum())
        .filter(|(shape, area)| !has_room(shape, area.abs()))
        .filter_map(|(shape, area)| is_narrow(shape).map(|around| (around, area.abs())))
        .collect();
    if filled.is_empty() {
        return shapes;
    }
    let gone = |shape: &Shape, area: f64| {
        let Some(path) = crate::vector::path(std::slice::from_ref(shape)) else { return false };
        let b = path.bounds();
        filled.iter().any(|&([l, t, r, bottom], hole)| area <= hole && b.left() >= l && b.top() >= t && b.right() <= r && b.bottom() <= bottom)
    };
    shapes.into_iter().zip(areas).filter(|(shape, area)| !gone(shape, area.abs())).map(|(shape, _)| shape).collect()
}

/// About how much a shape surrounds, positive or negative by which way round it goes.
/// Curves count with points along them: by their ends alone, a small round letter such
/// as a C or an S can seem to go the other way round, and be taken for a hole.
fn signed_area(shape: &Shape) -> f64 {
    let mut points = vec![shape.start];
    for segment in &shape.segments {
        let from = *points.last().unwrap_or(&shape.start);
        match *segment {
            Segment::Line(to) => points.push(to),
            Segment::Curve(a, b, to) => points.extend((1..=8).map(|step| {
                let t = f64::from(step) / 8.0;
                let u = 1.0 - t;
                let mix = |i: usize| u * u * u * from[i] + 3.0 * u * u * t * a[i] + 3.0 * u * t * t * b[i] + t * t * t * to[i];
                [mix(0), mix(1)]
            })),
        }
    }
    area(&points)
}

/// Whether there is room in a shape for a circle of `NARROWEST_HOLE` across for sure, by its
/// size alone. What has none is nowhere further from its outline than such a circle is wide
/// from its middle, so it is no larger than its outline is long times that.
fn has_room(shape: &Shape, area: f64) -> bool {
    let far = |a: Point, b: Point| (a[0] - b[0]).hypot(a[1] - b[1]);
    let (mut from, mut long) = (shape.start, 0.0);
    for segment in &shape.segments {
        // A curve is never longer than the way along its handles.
        let (way, to) = match *segment {
            Segment::Line(to) => (far(from, to), to),
            Segment::Curve(a, b, to) => (far(from, a) + far(a, b) + far(b, to), to),
        };
        long += way;
        from = to;
    }
    // Some more, as `is_narrow` looks at whole pixels.
    area > (long + far(from, shape.start)) * (NARROWEST_HOLE / 2.0 + 2.0)
}

/// The box around a shape, if nowhere in it is there room for a circle of
/// `NARROWEST_HOLE` across.
fn is_narrow(shape: &Shape) -> Option<[f32; 4]> {
    let path = crate::vector::path(std::slice::from_ref(shape))?;
    let b = path.bounds();
    let around = [b.left(), b.top(), b.right(), b.bottom()];
    let reach = (NARROWEST_HOLE / 2.0) as i64;
    if f64::from(b.width().min(b.height())) < NARROWEST_HOLE {
        return Some(around);
    }
    let (w, h) = (b.width().ceil() as u32 + 2, b.height().ceil() as u32 + 2);
    let mut inside = tiny_skia::Mask::new(w, h)?;
    let place = tiny_skia::Transform::from_translate(1.0 - b.left(), 1.0 - b.top());
    inside.fill_path(&path, tiny_skia::FillRule::Winding, false, place);
    let (w, h, data) = (i64::from(w), i64::from(h), inside.data());
    let at = |x: i64, y: i64| x >= 0 && y >= 0 && x < w && y < h && data[(y * w + x) as usize] > 127;
    let disk: Vec<(i64, i64)> = (-reach..=reach).flat_map(|dy| (-reach..=reach).map(move |dx| (dx, dy))).filter(|(dx, dy)| dx * dx + dy * dy <= reach * reach).collect();
    let room = (0..h).any(|y| (0..w).any(|x| disk.iter().all(|&(dx, dy)| at(x + dx, y + dy))));
    (!room).then_some(around)
}

pub fn trace(sheet: &Sheet) -> Vec<Shape> {
    trace_values(sheet.width, sheet.height, |at| sheet.pixels[at][4])
}

/// Traces where a value from 0 to 255 goes past the middle.
pub fn trace_values(width: usize, height: usize, value: impl Fn(usize) -> u8 + Sync) -> Vec<Shape> {
    trace_enlarged(width, height, 1.0, value)
}

/// As `trace_values`, for a picture that was made this many times larger, so that its
/// corners are rounded off over more pixels.
pub fn trace_enlarged(width: usize, height: usize, times: f64, value: impl Fn(usize) -> u8 + Sync) -> Vec<Shape> {
    let mut outlines = outlines(width as i64, height as i64, value);
    outlines.retain(|points| area(points).abs() >= SPECK);
    outlines.into_par_iter().map(|points| Outline::new(points, times.max(1.0)).fit()).collect()
}

fn area(points: &[Point]) -> f64 {
    let next = points.iter().cycle().skip(1);
    points.iter().zip(next).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum::<f64>() / 2.0
}

// ------------------------------------------------------------- finding edges

/// Follows every edge all the way round, with the artwork on the same side.
fn outlines(w: i64, h: i64, value: impl Fn(usize) -> u8 + Sync) -> Vec<Vec<Point>> {
    let opacity = |x: i64, y: i64| -> f64 {
        let inside = x >= 0 && y >= 0 && x < w && y < h;
        if inside { f64::from(value((y * w + x) as usize)) } else { 0.0 }
    };
    // Every pair of neighbouring pixels has a number: from a pixel to the one
    // on its right (even) or below it (odd).
    let wide = w + 1;
    let pair = |x: i64, y: i64, down: bool| ((y + 1) * wide + x + 1) * 2 + i64::from(down);

    // Looks at the pixels in blocks of two by two. The edge enters and leaves
    // a block between neighbours on opposite sides of it, if not all four are alike.
    let solid_row = |y: i64, row: &mut Vec<u8>| {
        row.clear();
        row.resize(w as usize + 2, 0);
        if (0..h).contains(&y) {
            let from = (y * w) as usize;
            row[1..=w as usize].iter_mut().enumerate().for_each(|(x, on)| *on = u8::from(f64::from(value(from + x)) > EDGE));
        }
    };
    let find = |y: i64, above: &[u8], below: &[u8]| -> Vec<(i64, i64)> {
        let mut found = Vec::new();
        for x in mixed(above, below) {
            let x = x as i64 - 1;
            let corners = [opacity(x, y), opacity(x + 1, y), opacity(x + 1, y + 1), opacity(x, y + 1)];
            let solid = corners.map(|v| v > EDGE);
            let sides = [pair(x, y, false), pair(x + 1, y, true), pair(x, y + 1, false), pair(x, y, true)];
            // Going round the block: where it turns solid, and where it stops.
            let enter = |i: usize| !solid[i] && solid[(i + 1) % 4];
            let leave = |i: usize| solid[i] && !solid[(i + 1) % 4];
            let joined = corners.iter().sum::<f64>() / 4.0 > EDGE;
            for i in (0..4).filter(|&i| enter(i)) {
                let order = if joined { [3, 2, 1] } else { [1, 2, 3] };
                let out = order.into_iter().map(|d| (i + d) % 4).find(|&o| leave(o));
                found.push((sides[i], sides[out.expect("what turns solid also stops")]));
            }
        }
        found
    };
    const ROWS: i64 = 64;
    let bands: Vec<i64> = (-1..h).step_by(ROWS as usize).collect();
    let in_band = |first: i64| {
        let (mut above, mut below) = (Vec::new(), Vec::new());
        solid_row(first, &mut above);
        let mut found = Vec::new();
        for y in first..(first + ROWS).min(h) {
            solid_row(y + 1, &mut below);
            found.extend(find(y, &above, &below));
            std::mem::swap(&mut above, &mut below);
        }
        found
    };
    let steps: Vec<(i64, i64)> = bands.into_par_iter().flat_map_iter(in_band).collect();

    let place = |pair: i64| -> Point {
        let (at, down) = (pair / 2, pair % 2 == 1);
        let (x, y) = (at % wide - 1, at / wide - 1);
        let (a, b) = (opacity(x, y), if down { opacity(x, y + 1) } else { opacity(x + 1, y) });
        let part = (EDGE - a) / (b - a);
        let (x, y) = (x as f64 + 0.5, y as f64 + 0.5);
        if down { [x, y + part] } else { [x + part, y] }
    };
    let mut next: ByNumber<u64, i64> = steps.iter().map(|&(from, to)| (from as u64, to)).collect();
    let mut outlines = Vec::new();
    for (start, _) in steps {
        let mut points: Vec<Point> = Vec::new();
        let mut at = start;
        while let Some(to) = next.remove(&(at as u64)) {
            let point = place(at);
            if points.last().is_none_or(|last| distance(*last, point) > 0.05) {
                points.push(point);
            }
            at = to;
        }
        if points.len() > 2 {
            outlines.push(points);
        }
    }
    outlines
}

/// Where these two rows have blocks of two by two that are not all the same.
fn mixed(above: &[u8], below: &[u8]) -> Vec<usize> {
    const MANY: usize = 32;
    let mut found = Vec::new();
    let last = above.len() - 1;
    for from in (0..last).step_by(MANY) {
        let to = (from + MANY).min(last);
        let (a, b, c, d) = (&above[from..to], &above[from + 1..=to], &below[from..to], &below[from + 1..=to]);
        let differs = |i: usize| (a[i] ^ b[i]) | (a[i] ^ c[i]) | (a[i] ^ d[i]);
        if (0..to - from).fold(0, |any, i| any | differs(i)) > 0 {
            found.extend((0..to - from).filter(|&i| differs(i) > 0).map(|i| from + i));
        }
    }
    found
}

// ----------------------------------------------------------------- the curves

fn distance(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn minus(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}

fn along(a: Point, direction: Point, length: f64) -> Point {
    [a[0] + direction[0] * length, a[1] + direction[1] * length]
}

fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn unit(a: Point) -> Option<Point> {
    let length = a[0].hypot(a[1]);
    (length > 1e-9).then(|| [a[0] / length, a[1] / length])
}

/// The edge at one place, with pixel steps evened out.
struct Bend {
    place: Point,
    direction: Point,
    /// How far the points around it are off on average.
    off: f64,
}

struct Outline {
    points: Vec<Point>,
    /// Distance along the edge to each point, and all the way round.
    far: Vec<f64>,
    around: f64,
    /// How far the path may be from each point.
    room: Vec<f64>,
    /// How many times larger the picture was made.
    times: f64,
}

impl Outline {
    fn new(points: Vec<Point>, times: f64) -> Self {
        let mut far = Vec::with_capacity(points.len());
        let mut total = 0.0;
        for (i, &point) in points.iter().enumerate() {
            far.push(total);
            total += distance(point, points[(i + 1) % points.len()]);
        }
        let room = vec![CLOSE; points.len()];
        Self { points, far, around: total, room, times }
    }

    /// How far to look along both sides of a corner.
    fn arm(&self) -> f64 {
        ARM * self.times.powf(ARM_GROWS)
    }

    fn wrap(&self, i: isize) -> usize {
        let count = self.points.len() as isize;
        // At most once around, so there is no need to divide.
        (if i < 0 { i + count } else if i >= count { i - count } else { i }) as usize
    }

    /// Distance along the edge from one point forward to another.
    fn between(&self, from: usize, to: usize) -> f64 {
        let ahead = self.far[to] - self.far[from];
        if ahead < 0.0 { ahead + self.around } else { ahead }
    }

    /// Points on one side of a point, up to a distance along the edge.
    fn side(&self, from: usize, step: isize, reach: f64) -> impl Iterator<Item = usize> {
        (1..self.points.len() as isize / 2).map(move |k| self.wrap(from as isize + step * k)).take_while(move |&i| {
            let gone = if step > 0 { self.between(from, i) } else { self.between(i, from) };
            gone <= reach
        })
    }

    fn fit(mut self) -> Shape {
        let corners = self.corners();
        self.measure_jaggedness(&corners);
        let count = self.points.len();
        // Corners move to where their sides meet, the rest stays where it is. The
        // pixels rounded the edge off next to such a corner, so the path doesn't
        // have to follow it there.
        for &(i, place) in &corners {
            if place != self.points[i] {
                let zone = (MEETS * self.times).max(ROUNDED * distance(place, self.points[i]));
                for step in [-1, 1] {
                    for k in 1..count as isize / 2 {
                        let j = self.wrap(i as isize + step * k);
                        if corners.iter().any(|c| c.0 == j) || distance(self.points[j], place) > zone {
                            break;
                        }
                        // It can't be further from the corner than this.
                        self.room[j] = self.room[j].max(distance(self.points[j], place) + CLOSE);
                    }
                }
            }
            self.points[i] = place;
        }
        let mut stops: Vec<usize> = corners.iter().map(|&(i, _)| i).collect();
        let smooth = stops.is_empty();
        if smooth {
            stops.push(self.calmest());
        }

        let one_run = |(k, &from): (usize, &usize)| {
            let to = stops[(k + 1) % stops.len()];
            let length = match (to + count - from) % count {
                0 => count,
                length => length,
            };
            let run: Vec<usize> = (0..=length).map(|k| (from + k) % count).collect();
            self.fit_run(&run, smooth)
        };
        let segments: Vec<Segment> = stops.par_iter().enumerate().flat_map_iter(one_run).collect();
        // Round shapes end where the first curve begins.
        let start = match segments.last() {
            Some(&Segment::Line(to) | &Segment::Curve(_, _, to)) => to,
            None => self.points[stops[0]],
        };
        Shape { start, segments }
    }

    /// Where the edge turns sharply, and the exact place of each corner. Corners close
    /// together, as at the end of a thin line, are only told apart by looking less far,
    /// and are kept if their sides can be followed to where they meet.
    fn corners(&self) -> Vec<(usize, Point)> {
        let mut found = self.corners_within(self.arm(), false);
        for arm in [ARM, ARM / 2.0] {
            if arm >= self.arm() {
                continue;
            }
            let near = |i: usize, j: usize| self.between(i, j).min(self.between(j, i)) < arm;
            let closer = self.corners_within(arm, true);
            // A corner whose sides didn't meet is two corners close together.
            found.retain(|&(j, place)| place != self.points[j] || !closer.iter().any(|&(i, _)| near(i, j)));
            let before = found.len();
            for (i, place) in closer {
                if !found[..before].iter().any(|&(j, _)| near(i, j)) {
                    found.push((i, place));
                }
            }
        }
        found.sort_by_key(|&(i, _)| i);
        found
    }

    fn corners_within(&self, arm: f64, must_meet: bool) -> Vec<(usize, Point)> {
        let count = self.points.len();
        if self.around < 4.0 * arm {
            return Vec::new();
        }
        let turn = |i: usize, reach: f64| -> f64 {
            let end = |step| self.side(i, step, reach).last();
            let (Some(before), Some(after)) = (end(-1), end(1)) else { return 0.0 };
            let arrive = unit(minus(self.points[i], self.points[before]));
            let depart = unit(minus(self.points[after], self.points[i]));
            match (arrive, depart) {
                (Some(a), Some(b)) => dot(a, b).clamp(-1.0, 1.0).acos(),
                _ => 0.0,
            }
        };
        let turns: Vec<f64> = (0..count).into_par_iter().with_min_len(MANY).map(|i| turn(i, arm)).collect();
        let mut found = Vec::new();
        for i in 0..count {
            if turns[i] < SHARP {
                continue;
            }
            let sharpest = |step| {
                self.side(i, step, arm * 0.7)
                    .all(|j| turns[j] < turns[i] || (turns[j] == turns[i] && j > i))
            };
            // On a curve the turn is spread out, at a corner it is all in one place.
            // Corners close together are rounded off by more of their arms, but they
            // must meet as well.
            let spread = if must_meet { 0.4 } else { 0.62 };
            if sharpest(-1) && sharpest(1) && turn(i, arm / 2.0) > turns[i] * spread {
                match self.meeting_point(i, arm) {
                    // Small round dots turn sharply too, but then no side is straight.
                    Some(_) if must_meet && !self.straight_side(i) => {}
                    Some(place) => found.push((i, place)),
                    None if !must_meet => found.push((i, self.points[i])),
                    None => {}
                }
            }
        }
        found
    }

    /// Whether one side of a corner stays straight as far as corners are usually looked for.
    fn straight_side(&self, corner: usize) -> bool {
        [-1, 1].into_iter().any(|step| {
            let here = self.points[corner];
            let skip = MEETS * self.times.powf(ARM_GROWS);
            let side: Vec<Point> = self
                .side(corner, step, self.arm() + skip)
                .map(|i| self.points[i])
                .filter(|&p| distance(p, here) > skip)
                .collect();
            side.len() >= 3 && distance(side[0], side[side.len() - 1]) > self.arm() * 0.8 && straight_line(&side).is_some()
        })
    }

    /// Where the two sides of a corner would meet if they carried on.
    fn meeting_point(&self, corner: usize, arm: f64) -> Option<Point> {
        // Sharp corners are rounded off further along their sides, so look further
        // out if the sides aren't straight close by.
        let tries: &[f64] = if arm < ARM { &[0.5, 1.0, 2.0] } else { &[1.0, 2.0, 3.5] };
        tries.iter().find_map(|&further| self.meeting_beyond(corner, arm, further))
    }

    fn meeting_beyond(&self, corner: usize, arm: f64, further: f64) -> Option<Point> {
        let here = self.points[corner];
        let skip = MEETS * arm / ARM * further;
        let line = |step| {
            let points: Vec<Point> = self
                .side(corner, step, arm + skip)
                .filter(|&i| distance(self.points[i], here) > skip)
                .map(|i| self.points[i])
                .collect();
            straight_line(&points)
        };
        let ((a, along_a), (b, along_b)) = (line(-1)?, line(1)?);
        let cross = along_a[0] * along_b[1] - along_a[1] * along_b[0];
        if cross.abs() < 0.3 {
            return None;
        }
        let gap = minus(b, a);
        let meet = along(a, along_a, (gap[0] * along_b[1] - gap[1] * along_b[0]) / cross);
        // Enlarged pictures are rounded off more, and sharp corners the most.
        let away = |middle: Point, direction: Point| {
            if dot(minus(middle, here), direction) < 0.0 { [-direction[0], -direction[1]] } else { direction }
        };
        let inside = dot(away(a, along_a), away(b, along_b)).clamp(-1.0, 1.0).acos();
        let half = (inside / 2.0).sin().max(0.2);
        let reach = MEETS + ROUNDING * (self.times - 1.0) * (1.0 / half - 0.5);
        (distance(meet, here) < reach).then_some(meet)
    }

    /// Straight pixel steps can't be followed exactly without making the path
    /// jagged too, so they get a little more room.
    fn measure_jaggedness(&mut self, corners: &[(usize, Point)]) {
        let mut is_corner = vec![false; self.points.len()];
        for &(i, _) in corners {
            is_corner[i] = true;
        }
        self.room = (0..self.points.len())
            .into_par_iter()
            .with_min_len(MANY)
            .map(|i| {
                let near = self.near(i, DIRECTION, |j| is_corner[j]);
                let off = self.steps(i, &near).unwrap_or(0.0);
                (CLOSE + off * JAGGED).min(FURTHEST)
            })
            .collect();
    }

    /// How far nearby points are off a smooth bend through them, on average. A bend
    /// that tightens, as where a straight edge goes round the end of a line, is smooth too:
    /// only pixel steps count.
    fn steps(&self, i: usize, near: &[usize]) -> Option<f64> {
        if near.len() < 6 {
            return self.curve_through(i, near).map(|bend| bend.off);
        }
        let at = |j: usize| {
            let ahead = self.between(i, j);
            if ahead > self.around / 2.0 { ahead - self.around } else { ahead }
        };
        // Least squares for p(t) = a + b t + c t2 + d t3, for x and y at once.
        let powers = |t: f64| [1.0, t, t * t, t * t * t];
        let [x, y] = least_squares(near.iter().map(|&j| (powers(at(j)), self.points[j])))?;
        let off: f64 = near
            .iter()
            .map(|&j| {
                let t = at(j);
                let place = |c: [f64; 4]| c[0] + t * (c[1] + t * (c[2] + t * c[3]));
                let off = minus([place(x), place(y)], self.points[j]);
                dot(off, off)
            })
            .sum();
        Some((off / near.len() as f64).sqrt())
    }

    /// Points on both sides of a point, stopping at `stop`.
    fn near(&self, i: usize, reach: f64, stop: impl Fn(usize) -> bool) -> Vec<usize> {
        let mut near = Vec::with_capacity(4 * reach as usize);
        near.extend(self.side(i, -1, reach).take_while(|&j| !stop(j)));
        near.reverse();
        near.push(i);
        near.extend(self.side(i, 1, reach).take_while(|&j| !stop(j)));
        near
    }

    /// Fits a gentle bend through nearby points, which evens out pixel steps.
    fn curve_through(&self, i: usize, near: &[usize]) -> Option<Bend> {
        if near.len() < 4 {
            return None;
        }
        let at = |j: usize| {
            let ahead = self.between(i, j);
            if ahead > self.around / 2.0 { ahead - self.around } else { ahead }
        };
        // Least squares for p(t) = a + b t + c t2, for x and y at once.
        let [x, y] = least_squares(near.iter().map(|&j| (at(j), self.points[j])).map(|(t, point)| ([1.0, t, t * t], point)))?;
        let off: f64 = near
            .iter()
            .map(|&j| {
                let t = at(j);
                let place = [x[0] + x[1] * t + x[2] * t * t, y[0] + y[1] * t + y[2] * t * t];
                let off = minus(place, self.points[j]);
                dot(off, off)
            })
            .sum();
        let off = (off / near.len() as f64).sqrt();
        Some(Bend { place: [x[0], y[0]], direction: unit([x[1], y[1]])?, off })
    }

    /// A good place to start when there are no corners.
    fn calmest(&self) -> usize {
        let bend = |i: usize| {
            let end = |step| self.side(i, step, ARM).last().map_or(self.points[i], |j| self.points[j]);
            let (a, b) = (end(-1), end(1));
            distance([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0], self.points[i])
        };
        (0..self.points.len()).step_by(3).min_by(|&a, &b| bend(a).total_cmp(&bend(b))).unwrap_or(0)
    }

    /// Covers the edge from corner to corner with curves as long as possible.
    fn fit_run(&self, run: &[usize], smooth: bool) -> Vec<Segment> {
        let end = run.len() - 1;
        // Most of it is asked for more than once.
        let known_stops = RefCell::new(ByNumber::<u64, (Point, Option<Point>)>::default());
        let known_pieces = RefCell::new(ByNumber::<u64, Option<Segment>>::default());
        // Where a curve begins or ends, and its direction if that isn't a corner.
        let stop = |at: usize| -> (Point, Option<Point>) {
            let corner = !smooth && (at == 0 || at == end);
            let find = || match self.bend(run, at, smooth).filter(|_| !corner) {
                Some(bend) => (bend.place, Some(bend.direction)),
                None => (self.points[run[at]], None),
            };
            *known_stops.borrow_mut().entry(at as u64).or_insert_with(find)
        };
        // The path from one place to another in one piece, if that is close enough.
        let piece_within = |from: usize, to: usize, room: f64| -> Option<Segment> {
            let (begin, finish) = (stop(from), stop(to));
            let part = &run[from..=to];
            // Straight from corner to corner stays a line.
            if begin.1.is_none() && finish.1.is_none() && self.is_straight(part) {
                return Some(Segment::Line(finish.0));
            }
            self.fit_curve(part, begin, finish, room)
        };
        // A small dot needs four curves to stay round.
        let longest = if smooth && self.around < DOT { (end / 4).max(2) } else { end };
        let piece = |from: usize, to: usize| {
            if to - from > longest {
                return None;
            }
            let find = || piece_within(from, to, 1.0);
            *known_pieces.borrow_mut().entry((from as u64) << 32 | to as u64).or_insert_with(find)
        };

        let mut stops = vec![0];
        let mut from = 0;
        while from < end {
            // Double the length while it fits, then close in on the longest one.
            let (mut good, mut bad) = (from, end + 1);
            let mut to = (from + 8).min(end);
            loop {
                if piece(from, to).is_some() {
                    good = to;
                } else {
                    bad = to;
                }
                if good == end || bad - good <= 1 {
                    break;
                }
                to = if bad > end { (good + (good - from) * 2).min(end) } else { (good + bad) / 2 };
            }
            from = good.max(from + 1);
            stops.push(from);
        }

        // A stop in an awkward place leads to more of them right after it. Leave
        // out what isn't needed, and try one stop in place of every two.
        let mut k = 0;
        while k + 2 < stops.len() {
            if piece(stops[k], stops[k + 2]).is_some() {
                stops.remove(k + 1);
                k = k.saturating_sub(2);
                continue;
            }
            if let Some(&to) = stops.get(k + 3) {
                let length = to - stops[k];
                // The middle is tried first, as that gives the most even curves.
                let middle = [8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14].map(|part| stops[k] + length * part / 16);
                let works = |&m: &usize| {
                    m > stops[k] && m < to && piece(stops[k], m).is_some() && piece(m, to).is_some()
                };
                if let Some(m) = middle.iter().copied().find(works) {
                    stops.splice(k + 1..k + 3, [m]);
                    k = k.saturating_sub(2);
                    continue;
                }
            }
            k += 1;
        }
        // Tiny pieces are only there to follow pixel steps.
        let loose = |from: usize, to: usize| {
            piece(from, to).or_else(|| (to - from <= longest).then(|| piece_within(from, to, SHORT_ROOM)).flatten())
        };
        let mut k = 0;
        while k + 2 < stops.len() {
            let short = |a: usize, b: usize| distance(stop(stops[a]).0, stop(stops[b]).0) < SHORT;
            let tiny = short(k, k + 1) || short(k + 1, k + 2);
            if tiny && loose(stops[k], stops[k + 2]).is_some() {
                stops.remove(k + 1);
                k = k.saturating_sub(1);
            } else {
                k += 1;
            }
        }
        let one = |pair: &[usize]| loose(pair[0], pair[1]).unwrap_or_else(|| Segment::Line(stop(pair[1]).0));
        stops.windows(2).map(one).collect()
    }

    fn is_straight(&self, part: &[usize]) -> bool {
        let (a, b) = (self.points[part[0]], self.points[part[part.len() - 1]]);
        let Some(direction) = unit(minus(b, a)) else { return false };
        part.iter().all(|&i| {
            let off = minus(self.points[i], a);
            (off[0] * direction[1] - off[1] * direction[0]).abs() <= self.room[i]
        })
    }

    fn bend(&self, run: &[usize], at: usize, smooth: bool) -> Option<Bend> {
        let (first, last) = (run[0], run[run.len() - 1]);
        let look = |reach| {
            let near = self.near(run[at], reach, |j| !smooth && (j == first || j == last));
            self.curve_through(run[at], &near)
        };
        let close = look(DIRECTION)?;
        if close.off > STEPPED
            && let Some(wider) = look(DIRECTION * 2.5)
            && wider.off < close.off * 1.5
        {
            return Some(wider);
        }
        Some(close)
    }

    /// One curve over part of the edge, or nothing if that isn't close enough.
    /// Without a direction the curve is free to leave or arrive as fits best.
    fn fit_curve(
        &self,
        part: &[usize],
        (start, leave): (Point, Option<Point>),
        (end, arrive): (Point, Option<Point>),
        room: f64,
    ) -> Option<Segment> {
        let arrive = arrive.map(|d| [-d[0], -d[1]]);
        let mut points: Vec<Point> = part.iter().map(|&i| self.points[i]).collect();
        let last = points.len() - 1;
        (points[0], points[last]) = (start, end);
        let mut times = vec![0.0];
        for pair in points.windows(2) {
            times.push(times[times.len() - 1] + distance(pair[0], pair[1]));
        }
        let length = times[times.len() - 1];
        if length < 1e-6 {
            return None;
        }
        times.iter_mut().for_each(|t| *t /= length);

        let mut rounds = 0;
        loop {
            let curve = best_curve(&points, &times, length, start, end, leave, arrive);
            rounds += 1;
            // Whether it is too far off somewhere, and so far that trying again is no use.
            let (mut off, hopeless) = (false, if rounds == 2 { 4.0 } else { f64::INFINITY });
            for ((&point, time), &i) in points.iter().zip(&mut times).zip(part) {
                *time = nearest_time(&curve, point, *time);
                let place = at_time(&curve, *time);
                off = off || is_further(place, point, self.room[i], room);
                if off && (rounds == 6 || is_further(place, point, self.room[i], hopeless)) {
                    return None;
                }
            }
            if !off {
                // A curve with a loop or a spike in it is longer than the edge.
                let places: Vec<Point> = (0..=24).map(|k| at_time(&curve, f64::from(k) / 24.0)).collect();
                let drawn: f64 = places.windows(2).map(|p| distance(p[0], p[1])).sum();
                return (drawn < length * 1.05 + 0.5).then_some(Segment::Curve(curve[1], curve[2], curve[3]));
            }
        }
    }
}

/// The line through points by least squares: a point on it and its direction.
fn straight_line(points: &[Point]) -> Option<(Point, Point)> {
    if points.len() < 3 {
        return None;
    }
    let count = points.len() as f64;
    let middle = [0, 1].map(|k| points.iter().map(|p| p[k]).sum::<f64>() / count);
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    for &point in points {
        let [x, y] = minus(point, middle);
        (xx, xy, yy) = (xx + x * x, xy + x * y, yy + y * y);
    }
    let angle = (2.0 * xy).atan2(xx - yy) / 2.0;
    let direction = [angle.cos(), angle.sin()];
    let off = points.iter().map(|&p| {
        let [x, y] = minus(p, middle);
        (x * direction[1] - y * direction[0]).abs()
    });
    (off.fold(0.0, f64::max) < 0.6).then_some((middle, direction))
}

/// Whether two points are further apart than this many times `room`. The exact distance takes
/// long to work out, so that is only done where it is too close to tell.
fn is_further(a: Point, b: Point, room: f64, times: f64) -> bool {
    let off = minus(a, b);
    let (far, most) = (dot(off, off), room * room * times * times);
    match () {
        () if far < most * 0.999_999 => false,
        () if far > most * 1.000_001 => true,
        () => distance(a, b) / room > times,
    }
}

/// How much of each of `N` things add up to the points as closely as possible, across and
/// down. For every point it is given how much of each thing there is there.
fn least_squares<const N: usize>(points: impl Iterator<Item = ([f64; N], Point)>) -> Option<[[f64; N]; 2]> {
    let mut sums = [[0.0; N]; N];
    let mut right = [[0.0; N]; 2];
    for (parts, point) in points {
        for r in 0..N {
            for c in r..N {
                sums[r][c] += parts[r] * parts[c];
            }
            right[0][r] += parts[r] * point[0];
            right[1][r] += parts[r] * point[1];
        }
    }
    mirror(&mut sums);
    solve(sums, right)
}

/// Fills in the lower left half, which is the same as the upper right one.
fn mirror<const N: usize>(sums: &mut [[f64; N]; N]) {
    for r in 1..N {
        for c in 0..r {
            sums[r][c] = sums[c][r];
        }
    }
}

/// Solves a small set of equations, for more than one right side at once.
fn solve<const N: usize, const M: usize>(mut m: [[f64; N]; N], mut right: [[f64; N]; M]) -> Option<[[f64; N]; M]> {
    for column in 0..N {
        let best = (column..N).max_by(|&a, &b| m[a][column].abs().total_cmp(&m[b][column].abs()))?;
        if m[best][column].abs() < 1e-9 {
            return None;
        }
        m.swap(column, best);
        right.iter_mut().for_each(|right| right.swap(column, best));
        for row in 0..N {
            if row != column {
                let part = m[row][column] / m[column][column];
                for k in column..N {
                    m[row][k] -= part * m[column][k];
                }
                right.iter_mut().for_each(|right| right[row] -= part * right[column]);
            }
        }
    }
    Some(right.map(|right| std::array::from_fn(|i| right[i] / m[i][i])))
}

fn at_time(curve: &[Point; 4], t: f64) -> Point {
    let s = 1.0 - t;
    let parts = [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t];
    [0, 1].map(|k| (0..4).map(|i| parts[i] * curve[i][k]).sum())
}

/// Moves a time on the curve closer to where the curve is nearest to the point.
fn nearest_time(curve: &[Point; 4], point: Point, t: f64) -> f64 {
    let s = 1.0 - t;
    let [a, b, c, d] = *curve;
    let off = minus(at_time(curve, t), point);
    let speed = [0, 1].map(|k| {
        3.0 * (s * s * (b[k] - a[k]) + 2.0 * s * t * (c[k] - b[k]) + t * t * (d[k] - c[k]))
    });
    let bend = [0, 1].map(|k| 6.0 * (s * (c[k] - 2.0 * b[k] + a[k]) + t * (d[k] - 2.0 * c[k] + b[k])));
    let under = dot(speed, speed) + dot(off, bend);
    if under <= 1e-12 { t } else { (t - dot(off, speed) / under).clamp(0.0, 1.0) }
}

/// The curve closest to all points at their times, by least squares.
fn best_curve(
    points: &[Point],
    times: &[f64],
    length: f64,
    start: Point,
    end: Point,
    leave: Option<Point>,
    arrive: Option<Point>,
) -> [Point; 4] {
    // Each handle can move along its direction, or freely if it has none.
    let ways = |direction: Option<Point>| match direction {
        Some(d) => [d, [0.0, 0.0]],
        None => [[1.0, 0.0], [0.0, 1.0]],
    };
    let (first, second) = (ways(leave), ways(arrive));
    let mut sums = [[0.0; 4]; 4];
    let mut right = [0.0; 4];
    for (&point, &t) in points.iter().zip(times) {
        let s = 1.0 - t;
        let (one, two) = (3.0 * s * s * t, 3.0 * s * t * t);
        let (from, to) = (s * s * s + one, t * t * t + two);
        let rest = [0, 1].map(|k| point[k] - start[k] * from - end[k] * to);
        let moves = [
            first[0].map(|v| v * one),
            first[1].map(|v| v * one),
            second[0].map(|v| v * two),
            second[1].map(|v| v * two),
        ];
        for r in 0..4 {
            for c in r..4 {
                sums[r][c] += dot(moves[r], moves[c]);
            }
            right[r] += dot(moves[r], rest);
        }
    }
    mirror(&mut sums);
    // A slight pull towards evenly spaced handles keeps short curves steady.
    let third = length / 3.0;
    let chord = unit(minus(end, start)).unwrap_or([1.0, 0.0]);
    let usual = [
        if leave.is_some() { [third, 0.0] } else { chord.map(|v| v * third) },
        if arrive.is_some() { [third, 0.0] } else { chord.map(|v| -v * third) },
    ];
    let pull = 1e-4 * points.len() as f64;
    for i in 0..4 {
        sums[i][i] += pull;
        right[i] += pull * usual[i / 2][i % 2];
    }
    let mut handles = solve(sums, [right]).map_or([usual[0][0], usual[0][1], usual[1][0], usual[1][1]], |[handles]| handles);
    // Handles that point backwards or are far too long make loops.
    for (i, direction) in [leave, arrive].into_iter().enumerate() {
        let size = handles[2 * i].hypot(handles[2 * i + 1]);
        if (direction.is_some() && handles[2 * i] < length * 0.02) || size > length * 1.2 {
            [handles[2 * i], handles[2 * i + 1]] = usual[i];
        }
    }
    let one = along(along(start, first[0], handles[0]), first[1], handles[1]);
    let two = along(along(end, second[0], handles[2]), second[1], handles[3]);
    [start, one, two, end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_round_letters_are_not_taken_for_holes() {
        // A large block, and a row of small C's below it, as in the line under a logo.
        let mut sheet = Sheet::new(420, 160);
        for y in 10..80 {
            for x in 10..410 {
                sheet.pixels[y * 420 + x] = [0, 0, 0, 255, 255];
            }
        }
        let mut middles = Vec::new();
        for (n, outer) in [5.5f64, 6.5, 7.5, 8.5, 9.5, 11.0, 12.5, 14.0].into_iter().enumerate() {
            let (mx, my) = (30.0 + n as f64 * 48.0, 115.0);
            middles.push([mx, my]);
            let inner = outer * 0.6;
            for y in 0..160 {
                for x in 0..420 {
                    let (dx, dy) = (x as f64 + 0.5 - mx, y as f64 + 0.5 - my);
                    let r = dx.hypot(dy);
                    let open = dx > 0.0 && dy.abs() < outer * 0.45;
                    if r <= outer && r >= inner && !open {
                        sheet.pixels[y * 420 + x] = [0, 0, 0, 255, 255];
                    }
                }
            }
        }
        let shapes = trace_mask(&sheet);
        for [mx, my] in middles {
            let found = shapes.iter().any(|shape| {
                let b = crate::vector::bounds(std::iter::once(shape)).unwrap();
                (b[0] as f64) < mx && mx < b[2] as f64 && (b[1] as f64) < my && my < b[3] as f64 && b[1] > 90
            });
            assert!(found, "the C at {mx} is kept");
        }
    }

    /// Draws a shape by how much of each pixel is inside it.
    fn drawn(inside: impl Fn(f64, f64) -> bool) -> Sheet {
        let mut sheet = Sheet::new(200, 200);
        for (i, pixel) in sheet.pixels.iter_mut().enumerate() {
            let (x, y) = ((i % 200) as f64, (i / 200) as f64);
            let parts = (0..256).filter(|k| {
                inside(x + (f64::from(k % 16) + 0.5) / 16.0, y + (f64::from(k / 16) + 0.5) / 16.0)
            });
            pixel[4] = (parts.count() * 255 / 256) as u8;
        }
        sheet
    }

    /// Places all along a shape.
    fn places(shape: &Shape) -> Vec<Point> {
        let mut from = shape.start;
        let mut out = Vec::new();
        for segment in &shape.segments {
            let curve = match *segment {
                Segment::Line(to) => [from, from, to, to],
                Segment::Curve(a, b, to) => [from, a, b, to],
            };
            out.extend((0..20).map(|k| at_time(&curve, f64::from(k) / 20.0)));
            from = curve[3];
        }
        out
    }

    #[test]
    fn a_ring_is_two_smooth_circles() {
        let sheet = drawn(|x, y| (40.0..70.0).contains(&(x - 100.3).hypot(y - 99.6)));
        let shapes = trace(&sheet);
        assert_eq!(shapes.len(), 2);
        for shape in &shapes {
            assert!(shape.segments.len() <= 8, "{} curves", shape.segments.len());
            for [x, y] in places(shape) {
                let far = (x - 100.3).hypot(y - 99.6);
                assert!((far - 40.0).abs().min((far - 70.0).abs()) < 0.3, "{far}");
            }
        }
    }

    #[test]
    fn a_tilted_box_keeps_its_sharp_corners() {
        let (sin, cos) = 0.3_f64.sin_cos();
        let turned = |x: f64, y: f64| ((x - 100.0) * cos + (y - 100.0) * sin, (y - 100.0) * cos - (x - 100.0) * sin);
        let sheet = drawn(|x, y| {
            let (a, b) = turned(x, y);
            a.abs() < 60.0 && b.abs() < 35.0
        });
        let shapes = trace(&sheet);
        assert_eq!(shapes.len(), 1);
        assert_eq!(shapes[0].segments.len(), 4, "{:?}", shapes[0]);
        for segment in &shapes[0].segments {
            let Segment::Line([x, y]) = *segment else { panic!("not a line") };
            let (a, b) = turned(x, y);
            assert!((a.abs() - 60.0).abs() < 0.2 && (b.abs() - 35.0).abs() < 0.2, "corner at {a} {b}");
        }
    }

    #[test]
    fn pixel_steps_become_a_straight_line() {
        let mut sheet = Sheet::new(200, 200);
        for (i, pixel) in sheet.pixels.iter_mut().enumerate() {
            let (x, y) = (i % 200, i / 200);
            pixel[4] = if (20..180).contains(&x) && y > 40 + x / 9 && y < 180 { 255 } else { 0 };
        }
        let shapes = trace(&sheet);
        assert_eq!(shapes.len(), 1);
        assert!(shapes[0].segments.len() <= 6, "{:?}", shapes[0]);
    }

    #[test]
    fn specks_are_left_out() {
        let mut sheet = drawn(|x, y| (x - 100.0).hypot(y - 100.0) < 50.0);
        sheet.pixels[200 * 10 + 10][4] = 255; // one dot outside
        sheet.pixels[200 * 100 + 100][4] = 0; // one hole inside
        assert_eq!(trace(&sheet).len(), 1);
    }

    #[test]
    fn what_has_room_by_its_size_is_never_narrow() {
        // From slivers to wide ones, long and short.
        let (mut wide, mut narrow) = (0, 0);
        for w in 1..40 {
            for h in [w, 3 * w, 400] {
                let (w, h) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
                let round = Shape {
                    start: [w, 0.0],
                    segments: vec![
                        Segment::Curve([w, 0.55 * h], [0.55 * w, h], [0.0, h]),
                        Segment::Curve([-0.55 * w, h], [-w, 0.55 * h], [-w, 0.0]),
                        Segment::Curve([-w, -0.55 * h], [-0.55 * w, -h], [0.0, -h]),
                        Segment::Curve([0.55 * w, -h], [w, -0.55 * h], [w, 0.0]),
                    ],
                };
                let square = Shape { start: [0.0, 0.0], segments: [[w, 0.0], [w, h], [0.0, h]].map(Segment::Line).to_vec() };
                for shape in [round, square] {
                    let room = has_room(&shape, signed_area(&shape).abs());
                    assert!(!room || is_narrow(&shape).is_none(), "{w} {h}");
                    (wide, narrow) = (wide + usize::from(room), narrow + usize::from(is_narrow(&shape).is_some()));
                }
            }
        }
        assert!(wide > 50 && narrow > 20, "{wide} {narrow}");
    }

    #[test]
    fn narrow_holes_are_left_out_of_a_mask() {
        // A square with a hairline gap, a small round hole that is narrow too, a wide hole,
        // and a dot inside that.
        let mut sheet = drawn(|x, y| {
            let solid = (20.0..180.0).contains(&x) && (20.0..180.0).contains(&y);
            let gap = (40.0..120.0).contains(&x) && (50.0..53.0).contains(&y);
            let narrow = (x - 60.0).hypot(y - 140.0) < 2.5;
            let wide = (x - 130.0).hypot(y - 130.0) < 20.0 && (x - 130.0).hypot(y - 130.0) > 4.0;
            solid && !gap && !narrow && !wide
        });
        sheet.pixels[200 * 10 + 10][4] = 0;
        assert_eq!(trace(&sheet).len(), 5);
        let mask = trace_mask(&sheet);
        assert_eq!(mask.len(), 3);
        let boxes: Vec<[usize; 4]> = mask.iter().map(|shape| crate::vector::bounds(std::iter::once(shape)).unwrap()).collect();
        assert!(boxes.iter().any(|b| b[0] >= 105 && b[2] <= 155), "{boxes:?}");
    }
}
