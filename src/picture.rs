//! Draws a sheet on screen with the graphics card, one square at a time. Squares
//! are made when they first come into view, so moving around costs next to nothing.

use std::{collections::HashMap, sync::Arc};

use eframe::egui::{
    Color32, ColorImage, Mesh, Painter, Pos2, Rect, Stroke, TextureFilter, TextureHandle, TextureOptions, Vec2,
    epaint::PathShape, pos2, vec2,
};
use rayon::prelude::*;

use crate::{
    bleed::Patch,
    preview::{Look, Preview},
    trace::{Segment, Shape},
};

/// Width and height of a square in pixels.
const TILE: usize = 256;
/// Squares to keep on the graphics card, 256 KB each.
const KEEP: usize = 800;
/// From this zoom on, the pixels of a picture are shown as small squares.
const PIXELS: f32 = 4.0;

pub struct Picture<L = Preview> {
    preview: Arc<L>,
    /// By size, column and row, with the last time each was drawn.
    tiles: HashMap<(Grid, usize, usize), (TextureHandle, u64)>,
    clock: u64,
    /// The zoom it was last drawn at.
    zoom: f32,
}

/// At what size the squares are made.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Grid {
    /// Halved this many times, and whether to show the separate pixels.
    Level(usize, bool),
    /// At exactly this zoom.
    Exact(u32),
}

/// A square that still has to be handed to the graphics card.
struct Square {
    place: (usize, usize),
    size: [usize; 2],
    pixels: Vec<u8>,
}

impl<L: Look> Picture<L> {
    pub fn new(preview: Arc<L>) -> Self {
        Self { preview, tiles: HashMap::new(), clock: 0, zoom: 0.0 }
    }

    pub fn preview(&self) -> Arc<L> {
        self.preview.clone()
    }

    pub fn size(&self) -> Vec2 {
        let (width, height) = self.preview.size();
        vec2(width as f32, height as f32)
    }

    #[cfg(test)]
    pub fn times_drawn(&self) -> u64 {
        self.clock
    }

    pub fn leave_screen(&mut self) {
        self.tiles.clear();
    }

    /// Draws the sheet so that `middle`, a place on the sheet, ends up at `centre`.
    /// `zoom` is the number of screen pixels per sheet pixel.
    pub fn draw(&mut self, painter: &Painter, centre: Pos2, middle: Vec2, zoom: f32) {
        self.clock += 1;
        let scale = painter.ctx().pixels_per_point();
        // Start on a whole screen pixel to keep the picture crisp.
        let corner = (centre.to_vec2() * scale - middle * zoom).round();
        // While the zoom changes, use squares that can be used again. After that
        // draw it once more at the exact size, if possible.
        let settled = zoom == self.zoom;
        self.zoom = zoom;
        let sheet = self.size();
        let exact = settled && self.preview.any_size();
        let larger = self.preview.larger() as i32;
        let (grid, size, grow) = if exact {
            (Grid::Exact(zoom.to_bits()), [sheet.x, sheet.y].map(|v| (v * zoom).ceil().max(1.0) as usize), 1.0)
        } else {
            // Always large enough, so that squares only get smaller on screen.
            let level = ((1.0 / zoom).log2() + 1e-4).floor() as i32 + larger;
            let level = level.clamp(0, self.preview.levels() as i32);
            // Screen pixels per picture pixel at this level.
            let grow = zoom * 2.0_f32.powi(level - larger);
            let level = level as usize;
            (Grid::Level(level, grow >= PIXELS), self.preview.level_size(level), grow)
        };

        let seen = painter.clip_rect();
        let range = |from: f32, to: f32, corner: f32, size: usize| {
            let square = TILE as f32 * grow;
            let first = ((from * scale - corner) / square).floor().max(0.0) as usize;
            let last = ((to * scale - corner) / square).ceil().max(0.0) as usize;
            first..last.min(size.div_ceil(TILE))
        };
        let columns = range(seen.left(), seen.right(), corner.x, size[0]);
        let rows = range(seen.top(), seen.bottom(), corner.y, size[1]);
        let places: Vec<(usize, usize)> = rows.flat_map(|row| columns.clone().map(move |column| (column, row))).collect();

        // Every square has a border of one pixel of the squares around it, which
        // makes it blend in with them.
        let edges = |index: usize, size: usize| {
            let (from, to) = (index * TILE, ((index + 1) * TILE).min(size));
            (from.saturating_sub(1), (to + 1).min(size), from, to)
        };
        let missing: Vec<(usize, usize)> =
            places.iter().copied().filter(|&(column, row)| !self.tiles.contains_key(&(grid, column, row))).collect();
        let preview: &L = &self.preview;
        let make = |place: (usize, usize)| {
            let ((left, right, ..), (top, bottom, ..)) = (edges(place.0, size[0]), edges(place.1, size[1]));
            let (from, size) = ([left, top], [right - left, bottom - top]);
            let pixels = match grid {
                Grid::Level(level, _) => preview.part(level, from, size),
                Grid::Exact(_) => preview.exact(zoom, from, size),
            };
            Square { place, size, pixels }
        };
        let made: Vec<Square> = missing.into_par_iter().map(make).collect();
        for Square { place: (column, row), size, pixels } in made {
            let image = ColorImage::from_rgba_premultiplied(size, &pixels);
            let options = match grid {
                Grid::Level(_, false) => TextureOptions::LINEAR,
                _ => TextureOptions { minification: TextureFilter::Linear, ..TextureOptions::NEAREST },
            };
            let texture = painter.ctx().load_texture("sheet", image, options);
            self.tiles.insert((grid, column, row), (texture, 0));
        }
        for (column, row) in places {
            let Some((texture, used)) = self.tiles.get_mut(&(grid, column, row)) else { continue };
            *used = self.clock;
            let ((left, _, x1, x2), (top, _, y1, y2)) = (edges(column, size[0]), edges(row, size[1]));
            let on_screen = |x: usize, y: usize| ((corner + vec2(x as f32, y as f32) * grow) / scale).to_pos2();
            let whole = texture.size_vec2();
            let inside = |x: usize, y: usize| pos2((x - left) as f32 / whole.x, (y - top) as f32 / whole.y);
            let mut mesh = Mesh::with_texture(texture.id());
            mesh.add_rect_with_uv(
                Rect::from_min_max(on_screen(x1, y1), on_screen(x2, y2)),
                Rect::from_min_max(inside(x1, y1), inside(x2, y2)),
                Color32::WHITE,
            );
            painter.add(mesh);
        }
        if !exact && self.preview.any_size() {
            painter.ctx().request_repaint();
        }
        if self.tiles.len() > KEEP {
            // Drop the half that went out of view first.
            let mut times: Vec<u64> = self.tiles.values().map(|(_, used)| *used).collect();
            times.sort_unstable();
            let limit = times[times.len() / 2].min(self.clock - 1);
            self.tiles.retain(|_, (_, used)| *used > limit);
        }
    }
}

impl Picture {
    /// Changes a part of the sheet, and forgets the squares that show it.
    pub fn change(&mut self, patch: &Patch) {
        Arc::make_mut(&mut self.preview).change(patch);
        let (right, bottom) = (patch.left + patch.width, patch.top + patch.pixels.len() / patch.width);
        self.tiles.retain(|&(grid, column, row), _| {
            let Grid::Level(level, _) = grid else { return false };
            let touches = |index: usize, from: usize, to: usize| {
                let (from, to) = (from >> level, to.div_ceil(1 << level));
                index * TILE < to + 2 && from < (index + 1) * TILE + 2
            };
            !(touches(column, patch.left, right) && touches(row, patch.top, bottom))
        });
    }
}

/// Draws the path over a sheet that was drawn with the same place and zoom.
pub fn draw_path(painter: &Painter, shapes: &[Shape], centre: Pos2, middle: Vec2, zoom: f32) {
    let scale = painter.ctx().pixels_per_point();
    let corner = (centre.to_vec2() * scale - middle * zoom).round();
    let place = |[x, y]: [f64; 2]| ((vec2(x as f32, y as f32) * zoom + corner) / scale).to_pos2();
    let seen = painter.clip_rect().expand(4.0);
    let mut lines: Vec<Vec<Pos2>> = Vec::new();
    for shape in shapes {
        let mut from = place(shape.start);
        let mut line: Vec<Pos2> = Vec::new();
        for segment in &shape.segments {
            let [a, b, to] = match *segment {
                Segment::Line(to) => [from, place(to), place(to)],
                Segment::Curve(a, b, to) => [place(a), place(b), place(to)],
            };
            if seen.intersects(Rect::from_points(&[from, a, b, to])) {
                if line.is_empty() {
                    line.push(from);
                }
                let steps = match segment {
                    Segment::Line(_) => 1,
                    Segment::Curve(..) => ((to - from).length() / 5.0).ceil().clamp(1.0, 40.0) as usize,
                };
                for k in 1..=steps {
                    let t = k as f32 / steps as f32;
                    let s = 1.0 - t;
                    let at = from.to_vec2() * (s * s * s)
                        + a.to_vec2() * (3.0 * s * s * t)
                        + b.to_vec2() * (3.0 * s * t * t)
                        + to.to_vec2() * (t * t * t);
                    // Skip what is too small to see.
                    if line.last().is_none_or(|last| last.distance(at.to_pos2()) > 0.5) {
                        line.push(at.to_pos2());
                    }
                }
            } else if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            from = to;
        }
        lines.push(line);
    }
    lines.retain(|line| line.len() > 1);
    // A light edge keeps the line visible on any colour.
    for (width, colour) in [(3.0, Color32::WHITE), (1.4, Color32::from_rgb(0, 110, 255))] {
        painter.extend(lines.iter().map(|line| PathShape::line(line.clone(), Stroke::new(width, colour)).into()));
    }
}
