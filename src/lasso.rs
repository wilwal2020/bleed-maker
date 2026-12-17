//! Parts of a logo that were drawn around. Each gets an outline of one colour, whatever
//! the other settings are. Also drawing them, and their settings beside them.

use eframe::egui::{self, Button, Painter, Pos2, Rect, Response, RichText, Slider, Stroke, Ui, Vec2, pos2, vec2};
use rayon::prelude::*;

use crate::{
    bleed::{self, Fix, Patch, add_bleed, edge_colour_in, lift_marks},
    logos::Logos,
    look::{bold, look, slide},
    outline::{MOST_CHOKE, Solid},
    picker::colour_button_with,
    sheet::{Pixel, Sheet},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Lasso {
    /// Its corners. In Single logo as parts of the width and height of the logo, from its
    /// top left; elsewhere in pixels of the sheet.
    pub points: Vec<[f32; 2]>,
    /// The choke counts in pixels of the sheet, or in Single logo of the largest size.
    pub solid: Solid,
    /// In Add bleed, the logos whose bleed it changes.
    pub logos: Vec<usize>,
}

/// The corners of a lasso in pixels of a sheet, and what is done inside.
pub type InPixels = (Vec<[f32; 2]>, Solid);

impl Lasso {
    /// Its corners in the pixels of a sheet with the logo here.
    pub fn on(&self, logo: [usize; 4]) -> Vec<[f32; 2]> {
        on_logo(&self.points, logo)
    }

    /// Left, top, right and bottom of these corners.
    pub fn around(points: &[[f32; 2]]) -> [f32; 4] {
        let start = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        points.iter().fold(start, |[l, t, r, b], [x, y]| [l.min(*x), t.min(*y), r.max(*x), b.max(*y)])
    }

    /// Which pixels of an area of this size, starting here, are inside these corners.
    pub fn inside(points: &[[f32; 2]], corner: [usize; 2], size: [usize; 2]) -> Option<tiny_skia::Mask> {
        let mut path = tiny_skia::PathBuilder::new();
        let [first, rest @ ..] = points else { return None };
        path.move_to(first[0], first[1]);
        rest.iter().for_each(|[x, y]| path.line_to(*x, *y));
        path.close();
        let path = path.finish()?;
        let mut mask = tiny_skia::Mask::new(size[0] as u32, size[1] as u32)?;
        let place = tiny_skia::Transform::from_translate(-(corner[0] as f32), -(corner[1] as f32));
        mask.fill_path(&path, tiny_skia::FillRule::Winding, false, place);
        Some(mask)
    }
}

/// Corners as parts of a logo, in the pixels of a sheet with the logo here.
pub fn on_logo(points: &[[f32; 2]], logo: [usize; 4]) -> Vec<[f32; 2]> {
    let [left, top, right, bottom] = logo.map(|v| v as f32);
    points.iter().map(|[x, y]| [left + x * (right - left), top + y * (bottom - top)]).collect()
}

/// Whether enough was drawn around to be a lasso: `least` is the smallest area there is
/// room for, in the measure of the corners.
pub fn is_drawn(points: &[[f32; 2]], least: f32) -> bool {
    let [left, top, right, bottom] = Lasso::around(points);
    points.len() >= 3 && (right - left) * (bottom - top) > least
}

/// What tells these apart from others, nothing for none.
pub fn key_of(lassos: &[Lasso]) -> u64 {
    use std::hash::{Hash, Hasher};
    if lassos.is_empty() {
        return 0;
    }
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for lasso in lassos {
        lasso.points.iter().for_each(|point| point.map(f32::to_bits).hash(&mut hash));
        (lasso.solid.colour, lasso.solid.choke).hash(&mut hash);
    }
    hash.finish() | 1
}

/// Lassos whose corners are in pixels of the sheet already.
pub fn as_pixels(lassos: &[Lasso]) -> Vec<InPixels> {
    lassos.iter().map(|lasso| (lasso.points.clone(), lasso.solid)).collect()
}

/// How far in from its line a lasso takes to be done in full, in bleed widths, so that
/// it fades into what is around it.
const FADE: f32 = 2.0;

/// The part of the artwork around a lasso with an outline of one colour, made from
/// `from`, which starts at `corner` on the sheet. Gives where the part starts on the
/// sheet, the part, and how much of it each pixel takes, from 0 to 1. Only the outer edge
/// of the artwork and its bleed change: holes and specks inside stay as they are.
fn outlined(from: &Sheet, corner: [usize; 2], width: f32, (points, solid): &InPixels) -> Option<([usize; 2], Sheet, Vec<f32>)> {
    let [l, t, r, b] = Lasso::around(points);
    // Room for everything that what is inside depends on.
    let room = width.ceil() + (MOST_CHOKE + 8) as f32;
    let start = |v: f32| (v - room).floor().max(0.0) as usize;
    let end = |v: f32, i: usize, size: usize| ((v + room).ceil().max(0.0) as usize).min(corner[i] + size);
    let area = [start(l).max(corner[0]), start(t).max(corner[1]), end(r, 0, from.width), end(b, 1, from.height)];
    if area[0] >= area[2] || area[1] >= area[3] {
        return None;
    }
    // One colour for all of it, also if it has more than one part.
    let shifted: Vec<[f32; 2]> = points.iter().map(|[x, y]| [x - corner[0] as f32, y - corner[1] as f32]).collect();
    let solid = &Solid { colour: solid.colour.or_else(|| edge_colour(from, &shifted)), ..*solid };
    let (at, mut part) = bleed::cut(from, corner, area, 0);
    lift_marks(&mut part);
    let (w, h) = (part.width, part.height);
    let shape = bleed::find_shape(&part);
    let logos = Logos::find(&part);
    let fixes: Vec<Fix> = (0..logos.count()).map(|logo| Fix { logo, solid: Some(*solid), ..Fix::nothing(0) }).collect();
    // Which puts the marks back on top.
    add_bleed(&mut part, width, &logos, &fixes);
    let inside = Lasso::inside(points, at, [w, h])?;
    let inside: Vec<bool> = inside.data().iter().map(|v| *v > 0).collect();
    // Around the outer edge: what is empty, and as far in as the outline goes. Holes count
    // as well if the lasso has nothing else.
    let mut outside = bleed::outside_of(&shape, w);
    if !outside.iter().zip(&inside).any(|(out, inside)| *out && *inside) {
        outside = shape.iter().map(|s| !s).collect();
    }
    let from_outside = distance_to(&outside, w);
    let reach = solid.choke as f32 + 2.0;
    // Fully done only some way in from the line.
    let outside_lasso: Vec<bool> = inside.iter().map(|v| !v).collect();
    let from_line = distance_to(&outside_lasso, w);
    let fade = (width * FADE).max(4.0);
    let share = (0..w * h)
        .map(|at| {
            let near_edge = (reach + 1.0 - from_outside[at]).clamp(0.0, 1.0);
            let in_lasso = if inside[at] { ((from_line[at] - 0.5) / fade).clamp(0.0, 1.0) } else { 0.0 };
            near_edge * in_lasso
        })
        .collect();
    Some((at, part, share))
}

/// How far each pixel is from the nearest one in `set`, roughly, in rows of `w`.
fn distance_to(set: &[bool], w: usize) -> Vec<f32> {
    const FAR: f32 = 1e6;
    let h = set.len() / w.max(1);
    let mut far: Vec<f32> = set.iter().map(|&s| if s { 0.0 } else { FAR }).collect();
    let corner = std::f32::consts::SQRT_2;
    for y in 0..h {
        for x in 0..w {
            let mut d = far[y * w + x];
            if x > 0 {
                d = d.min(far[y * w + x - 1] + 1.0);
            }
            if y > 0 {
                d = d.min(far[(y - 1) * w + x] + 1.0);
                if x > 0 {
                    d = d.min(far[(y - 1) * w + x - 1] + corner);
                }
                if x + 1 < w {
                    d = d.min(far[(y - 1) * w + x + 1] + corner);
                }
            }
            far[y * w + x] = d;
        }
    }
    for y in (0..h).rev() {
        for x in (0..w).rev() {
            let mut d = far[y * w + x];
            if x + 1 < w {
                d = d.min(far[y * w + x + 1] + 1.0);
            }
            if y + 1 < h {
                d = d.min(far[(y + 1) * w + x] + 1.0);
                if x + 1 < w {
                    d = d.min(far[(y + 1) * w + x + 1] + corner);
                }
                if x > 0 {
                    d = d.min(far[(y + 1) * w + x - 1] + corner);
                }
            }
            far[y * w + x] = d;
        }
    }
    far
}

/// `share` of `to` over `from`, the inks counted by how much there is of each.
fn mix(from: Pixel, to: Pixel, share: f32) -> Pixel {
    if share >= 1.0 {
        return to;
    }
    if share <= 0.0 {
        return from;
    }
    let [a, b] = [from[4], to[4]].map(f32::from);
    let opacity = a * (1.0 - share) + b * share;
    if opacity <= 0.0 {
        return [0; 5];
    }
    let mut out = [0; 5];
    for i in 0..4 {
        let ink = (f32::from(from[i]) * a * (1.0 - share) + f32::from(to[i]) * b * share) / opacity;
        out[i] = ink.round().clamp(0.0, 255.0) as u8;
    }
    out[4] = opacity.round().clamp(0.0, 255.0) as u8;
    out
}

/// Gives what is inside each lasso an outline of one colour, also in the bleed. `from` is
/// the artwork without bleed, of the same size as `sheet`.
pub fn paint(sheet: &mut Sheet, from: &Sheet, width: f32, lassos: &[InPixels]) {
    let wide = sheet.width;
    for lasso in lassos {
        let Some(([left, top], part, share)) = outlined(from, [0, 0], width, lasso) else { continue };
        let pw = part.width;
        sheet.pixels.par_chunks_mut(wide).skip(top).take(part.height).enumerate().for_each(|(y, row)| {
            for x in 0..pw.min(wide.saturating_sub(left)) {
                let at = y * pw + x;
                if share[at] > 0.0 {
                    row[left + x] = mix(row[left + x], part.pixels[at], share[at]);
                }
            }
        });
    }
}

/// The same for the new bleed of one logo: only the pixels it has change. `from` starts
/// at `corner` on the sheet.
pub fn paint_patch(patch: &mut Patch, from: &Sheet, corner: [usize; 2], width: f32, lassos: &[InPixels]) {
    let high = patch.pixels.len() / patch.width.max(1);
    for lasso in lassos {
        let Some(([left, top], part, share)) = outlined(from, corner, width, lasso) else { continue };
        for y in 0..part.height {
            let Some(py) = (top + y).checked_sub(patch.top).filter(|py| *py < high) else { continue };
            for x in 0..part.width {
                let Some(px) = (left + x).checked_sub(patch.left).filter(|px| *px < patch.width) else { continue };
                let at = y * part.width + x;
                if share[at] > 0.0
                    && let Some(own) = &mut patch.pixels[py * patch.width + px]
                {
                    *own = mix(*own, part.pixels[at], share[at]);
                }
            }
        }
    }
}

/// The colour that most of the edge inside these corners has, in pixels of the sheet.
pub fn edge_colour(sheet: &Sheet, points: &[[f32; 2]]) -> Option<[u8; 3]> {
    let [l, t, r, b] = Lasso::around(points);
    let area = [l.floor().max(0.0) as usize, t.floor().max(0.0) as usize, (r.ceil().max(0.0) as usize).min(sheet.width), (b.ceil().max(0.0) as usize).min(sheet.height)];
    if area[0] >= area[2] || area[1] >= area[3] {
        return None;
    }
    let size = [area[2] - area[0], area[3] - area[1]];
    let inside = Lasso::inside(points, [area[0], area[1]], size)?;
    let at = |x: usize, y: usize| {
        let (x, y) = (x.wrapping_sub(area[0]), y.wrapping_sub(area[1]));
        x < size[0] && y < size[1] && inside.data()[y * size[0] + x] > 0
    };
    edge_colour_in(sheet, area, at)
}

// ------------------------------------------------------------------------- drawing

/// Follows the pointer while it is dragged with the left button, and gives the corners
/// once it is let go. The other buttons move the view as usual. `to_sheet` turns a place
/// in the window into a corner, `in_window` the other way.
pub fn track(
    drawing: &mut Option<Vec<[f32; 2]>>,
    response: &Response,
    moving: bool,
    to_sheet: impl Fn(Pos2) -> Option<[f32; 2]>,
    in_window: impl Fn([f32; 2]) -> Pos2,
) -> Option<Vec<[f32; 2]>> {
    let at = response.interact_pointer_pos().or(response.hover_pos());
    let left = egui::PointerButton::Primary;
    if response.drag_started_by(left)
        && !moving
        && let Some(corner) = at.and_then(&to_sheet)
    {
        *drawing = Some(vec![corner]);
    }
    if let Some(points) = drawing
        && response.dragged_by(left)
        && let Some(at) = at
        && let Some(last) = points.last()
        // Only corners that are far enough apart on the screen.
        && in_window(*last).distance(at) >= 3.0
        && let Some(corner) = to_sheet(at)
    {
        points.push(corner);
    }
    if !response.dragged_by(left) {
        return drawing.take();
    }
    None
}

/// While the colour of a lasso is being picked: a click on the picture gives it the
/// colour there, `clicked`, and any other click stops it. Gives true if one was changed.
pub fn pick_colour(ui: &Ui, pick: &mut Option<usize>, lassos: &mut [Lasso], clicked: Option<Option<[u8; 3]>>) -> bool {
    let Some(at) = *pick else { return false };
    match clicked {
        Some(colour) => {
            *pick = None;
            if let (Some(colour), Some(lasso)) = (colour, lassos.get_mut(at)) {
                lasso.solid.colour = Some(colour);
                return true;
            }
        }
        None if ui.input(|i| i.pointer.primary_clicked() || i.key_pressed(egui::Key::Escape)) => *pick = None,
        None => {}
    }
    false
}

/// The line around a lasso: whole while lassos are being made, dashed otherwise.
pub fn draw(ui: &Ui, painter: &Painter, line: &[Pos2], whole: bool) {
    let Some(&first) = line.first() else { return };
    let mut line = line.to_vec();
    line.push(first);
    let look = look(ui);
    painter.line(line.clone(), Stroke::new(3.5, look.header));
    if whole {
        painter.line(line, Stroke::new(2.0, look.accent));
    } else {
        painter.extend(egui::Shape::dashed_line(&line, Stroke::new(2.0, look.accent), 7.0, 5.0));
    }
}

/// A lasso that is still being drawn.
pub fn draw_unfinished(ui: &Ui, painter: &Painter, line: Vec<Pos2>) {
    painter.line(line, Stroke::new(2.0, look(ui).accent));
}

/// The colour and choke of each lasso, beside it and not over it: in `space` if there is
/// room, or else anywhere in the window. `in_window` gives where its corners are, `edge`
/// the colour that most of its edge has. Clicking the colour also lets it be picked from
/// the picture: `pick` is the lasso that waits for that. Gives true if one was changed.
pub fn settings(
    ui: &Ui,
    salt: impl std::hash::Hash + std::fmt::Debug + Copy,
    space: Rect,
    lassos: &mut Vec<Lasso>,
    pick: &mut Option<usize>,
    in_window: impl Fn(&Lasso) -> Vec<Pos2>,
    edge: impl Fn(&Lasso) -> Option<[u8; 3]>,
) -> bool {
    let (mut changed, mut remove) = (false, None);
    let whole = ui.ctx().content_rect();
    for (at, lasso) in lassos.iter_mut().enumerate() {
        let line = in_window(lasso);
        let around = Rect::from_points(&line);
        if !around.intersects(space) {
            continue;
        }
        let id = egui::Id::unique(("lasso", salt, at));
        // As large as it was last time.
        let size: Vec2 = ui.ctx().data(|data| data.get_temp(id.with("size"))).unwrap_or(vec2(250.0, 72.0));
        let place = place_beside(around, size, space, whole);
        let shown = egui::Area::new(id).fixed_pos(place).constrain_to(whole).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(bold("Outline", 13.0));
                    ui.add_space(6.0);
                    const GREY: [u8; 3] = [128; 3];
                    let mut colour = lasso.solid.colour.unwrap_or(GREY);
                    let mut automatic = false;
                    let button = colour_button_with(ui, vec2(52.0, 22.0), &mut colour, "Colour of the outline", |ui| {
                        ui.label(RichText::new("Or click a colour in the picture").weak());
                        let about = "The colour that most of the edge in this part has";
                        automatic = ui.button("Automatic").on_hover_text(about).clicked();
                    });
                    if *pick == Some(at) {
                        ui.painter().rect_stroke(button.rect.expand(2.0), 3.0, Stroke::new(2.0, look(ui).accent), egui::StrokeKind::Outside);
                    }
                    if button.on_hover_text("Click to choose a colour, or then click one in the picture").clicked() {
                        *pick = Some(at);
                    }
                    if automatic {
                        lasso.solid.colour = edge(lasso);
                        (changed, *pick) = (true, None);
                    } else if Some(colour) != lasso.solid.colour && colour != GREY {
                        lasso.solid.colour = Some(colour);
                        changed = true;
                    }
                    ui.add_space(6.0);
                    ui.visuals_mut().widgets.inactive.fg_stroke.color = look(ui).soft;
                    if ui.add(Button::new("Remove").frame(false)).clicked() {
                        remove = Some(at);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Choke");
                    let slider = Slider::new(&mut lasso.solid.choke, 0..=MOST_CHOKE).show_value(false);
                    let slider = slide(ui, slider, 120.0).on_hover_text("How far the colour goes in over the logo");
                    slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, "Choke"));
                    changed |= slider.changed();
                    ui.label(RichText::new(format!("{} px", lasso.solid.choke)).color(look(ui).accent));
                });
            });
        });
        let size = shown.response.rect.size();
        ui.ctx().data_mut(|data| data.insert_temp(id.with("size"), size));
    }
    if let Some(at) = remove {
        lassos.remove(at);
        (changed, *pick) = (true, None);
    }
    changed
}

/// Where a box of this size goes beside a lasso without covering it: on its right, left,
/// below or above, inside `space` if there is room there, or else inside `whole`.
pub fn place_beside(around: Rect, size: Vec2, space: Rect, whole: Rect) -> Pos2 {
    const GAP: f32 = 12.0;
    let free = around.expand(GAP / 2.0);
    let tries = |within: Rect| {
        let along_y = |top: f32| top.min(within.bottom() - size.y).max(within.top());
        let along_x = |left: f32| left.min(within.right() - size.x).max(within.left());
        [
            pos2(around.right() + GAP, along_y(around.top())),
            pos2(around.left() - GAP - size.x, along_y(around.top())),
            pos2(along_x(around.left()), around.bottom() + GAP),
            pos2(along_x(around.left()), around.top() - GAP - size.y),
        ]
    };
    let fits = |within: Rect, at: &Pos2| {
        let place = Rect::from_min_size(*at, size);
        within.contains_rect(place) && !place.intersects(free)
    };
    let in_space = tries(space).into_iter().find(|at| fits(space, at));
    in_space.or_else(|| tries(whole).into_iter().find(|at| fits(whole, at))).unwrap_or(tries(whole)[0])
}

/// A new lasso with the colour that most of its edge has.
pub fn new_lasso(points: Vec<[f32; 2]>, colour: Option<[u8; 3]>, logos: Vec<usize>) -> Lasso {
    Lasso { points, solid: Solid { colour, choke: crate::outline::DEFAULT_CHOKE }, logos }
}

/// Says what Lasso does, for the status line.
pub const HINT: &str = "Draw around a part of the logo to give it an outline of one colour. Escape when done";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_stay_off_the_lasso() {
        let whole = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 800.0));
        let size = vec2(250.0, 72.0);
        // Room on the right.
        let around = Rect::from_min_max(pos2(100.0, 100.0), pos2(300.0, 300.0));
        assert_eq!(place_beside(around, size, whole, whole), pos2(312.0, 100.0));
        // A lasso along the right edge gets them on its left.
        let around = Rect::from_min_max(pos2(800.0, 100.0), pos2(990.0, 300.0));
        assert_eq!(place_beside(around, size, whole, whole), pos2(538.0, 100.0));
        // A small space that is all lasso: outside it, in the window.
        let space = Rect::from_min_max(pos2(500.0, 300.0), pos2(800.0, 500.0));
        let around = space.shrink(10.0);
        let place = Rect::from_min_size(place_beside(around, size, space, whole), size);
        assert!(whole.contains_rect(place) && !place.intersects(around));
    }
    use crate::bleed::change_bleed;

    /// Two squares with an edge of another colour.
    fn sheet() -> Sheet {
        let mut sheet = Sheet::new(600, 300);
        for y in 80..220 {
            for x in (60_usize..240).chain(340..520) {
                // The top has another colour than the rest of the edge.
                let inner = (x % 280).abs_diff(150_usize) < 84 && (86..214).contains(&y);
                sheet.pixels[y * 600 + x] = match () {
                    () if y < 86 => [0, 0, 250, 0, 255],
                    () if inner => [0, 250, 250, 0, 255],
                    () => [250, 200, 0, 0, 255],
                };
            }
        }
        sheet
    }

    /// A dark red band with a thin pink edge on its left, and specks that can be seen
    /// through all over the red.
    fn grungy() -> Sheet {
        let mut sheet = Sheet::new(300, 300);
        for y in 50..250 {
            for x in 100..200 {
                let noise = ((x * 7919 + y * 104729) % 97) as u8;
                sheet.pixels[y * 300 + x] = match x - 100 {
                    d if d < 3 => [0, 60 + noise, 20 + noise / 3, 0, 255],
                    _ if noise % 10 == 0 => [0; 5],
                    _ => [20, 220, 200, 60, 255],
                };
            }
        }
        sheet
    }

    #[test]
    fn specks_inside_do_not_choose_the_colour() {
        let sheet = grungy();
        let points = [[80.0, 100.0], [130.0, 100.0], [130.0, 200.0], [80.0, 200.0]];
        let [r, g, b] = edge_colour(&sheet, &points).expect("an edge");
        // Pink, as most of the edge is, and not the red that most specks have around them.
        let red = sheet.seen([20, 220, 200, 60]);
        assert!(r > 220 && f32::from(g) > red[1] + 60.0 && f32::from(b) > red[2] + 60.0, "{r} {g} {b}");
    }

    #[test]
    fn a_lasso_changes_only_the_outer_edge_and_fades_in() {
        let original = grungy();
        let logos = Logos::find(&original);
        let mut whole = original.clone();
        add_bleed(&mut whole, 8.0, &logos, &[]);
        let plain = whole.clone();
        let lassos = vec![(vec![[80.0, 100.0], [180.0, 100.0], [180.0, 200.0], [80.0, 200.0]], Solid { colour: Some([0, 200, 0]), choke: 2 })];
        paint(&mut whole, &original, 8.0, &lassos);
        let at = |x: usize, y: usize| y * 300 + x;
        // The specks inside keep what they had.
        let inner = (110..190).flat_map(|y| (110..175).map(move |x| (x, y))).filter(|&(x, y)| whole.pixels[at(x, y)] != plain.pixels[at(x, y)]);
        assert_eq!(inner.count(), 0);
        // The bleed and the edge change in the middle of the lasso.
        let (full, edge) = (whole.pixels[at(96, 150)], whole.pixels[at(100, 150)]);
        assert!(full != plain.pixels[at(96, 150)] && edge != plain.pixels[at(100, 150)]);
        // And only partly near its line, more so further in.
        let [near, nearer] = [104, 108].map(|y| whole.pixels[at(96, y)]);
        assert!(near != full && near != plain.pixels[at(96, 104)] && nearer != near, "{near:?} {nearer:?} {full:?}");
        let green = |pixel: Pixel| i32::from(pixel[0]) + i32::from(pixel[2]) - i32::from(pixel[1]);
        assert!(green(near) < green(nearer) && green(nearer) < green(full), "{near:?} {nearer:?} {full:?}");
        // Nothing outside it.
        assert_eq!(whole.pixels[at(96, 98)], plain.pixels[at(96, 98)]);
    }

    #[test]
    fn a_lasso_looks_the_same_on_the_sheet_and_on_one_logo() {
        let original = sheet();
        let logos = Logos::find(&original);
        let width = 30.0;
        let lassos = vec![(vec![[20.0, 40.0], [150.0, 40.0], [150.0, 260.0], [20.0, 260.0]], Solid { colour: None, choke: 3 })];
        let mut whole = original.clone();
        add_bleed(&mut whole, width, &logos, &[]);
        let plain = whole.clone();
        paint(&mut whole, &original, width, &lassos);
        let left = logos.near(100.0, 150.0).expect("the left square");
        let mut patch = change_bleed(&original, [0, 0], width, &logos, Fix::nothing(left));
        paint_patch(&mut patch, &original, [0, 0], width, &lassos);
        let (mut same, mut changed) = (0, 0);
        for (y, row) in patch.pixels.chunks(patch.width).enumerate() {
            for (x, pixel) in row.iter().enumerate() {
                let Some(pixel) = pixel else { continue };
                let at = (patch.top + y) * whole.width + patch.left + x;
                assert_eq!(*pixel, whole.pixels[at], "{x} {y}");
                same += 1;
                changed += usize::from(whole.pixels[at] != plain.pixels[at]);
            }
        }
        assert!(same > 1000 && changed > 100, "{same} {changed}");
        // The other square stays as it was.
        assert_eq!(whole.pixels[150 * 600 + 530], plain.pixels[150 * 600 + 530]);
    }
}
