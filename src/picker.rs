//! A button with a colour on it, that opens a field and a strip to choose another.

use eframe::egui::{
    self, Color32, Mesh, Popup, PopupCloseBehavior, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
    pos2, vec2,
};

use crate::look::look;

/// Hue, how much colour, and how bright. All from 0 to 1.
type Hsv = [f32; 3];

pub const FIELD: Vec2 = vec2(236.0, 160.0);
const STRIP: Vec2 = vec2(236.0, 16.0);

fn to_hsv(colour: [u8; 3]) -> Hsv {
    let [r, g, b] = colour.map(|v| f32::from(v) / 255.0);
    let most = r.max(g).max(b);
    let range = most - r.min(g).min(b);
    let hue = match () {
        () if range == 0.0 => 0.0,
        () if most == r => ((g - b) / range).rem_euclid(6.0),
        () if most == g => (b - r) / range + 2.0,
        () => (r - g) / range + 4.0,
    };
    [hue / 6.0, if most == 0.0 { 0.0 } else { range / most }, most]
}

fn to_rgb([hue, much, bright]: Hsv) -> [u8; 3] {
    [5.0, 3.0, 1.0].map(|n| {
        let k = (n + hue * 6.0) % 6.0;
        let v = bright * (1.0 - much * k.min(4.0 - k).clamp(0.0, 1.0));
        (v * 255.0).round() as u8
    })
}

fn solid([r, g, b]: [u8; 3]) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// A rectangle whose colour runs from the first corner colours to the others: top
/// left, top right, bottom left, bottom right.
fn shade(mesh: &mut Mesh, place: Rect, corners: [Color32; 4]) {
    let first = mesh.vertices.len() as u32;
    let places = [place.left_top(), place.right_top(), place.left_bottom(), place.right_bottom()];
    places.into_iter().zip(corners).for_each(|(place, colour)| mesh.colored_vertex(place, colour));
    mesh.add_triangle(first, first + 1, first + 2);
    mesh.add_triangle(first + 1, first + 2, first + 3);
}

/// Where in the rectangle it is pressed, from 0 to 1 each way.
fn pressed(response: &Response) -> Option<Vec2> {
    let at = response.interact_pointer_pos()?;
    let place = response.rect;
    Some(((at - place.min) / place.size()).clamp(Vec2::ZERO, Vec2::splat(1.0)))
}

pub fn colour_button(ui: &mut Ui, size: Vec2, colour: &mut [u8; 3], name: &str) -> Response {
    colour_button_with(ui, size, colour, name, |_| {})
}

/// The same with something more below the field and the strip.
pub fn colour_button_with(ui: &mut Ui, size: Vec2, colour: &mut [u8; 3], name: &str, more: impl FnOnce(&mut Ui)) -> Response {
    let (place, button) = ui.allocate_exact_size(size, Sense::click());
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ColorWell, true, name));
    let look = look(ui);
    // It can be the colour of what is behind it, so it needs an edge.
    let edge = if button.hovered() || button.has_focus() { look.ink } else { look.rail };
    ui.painter().rect(place, 2.0, solid(*colour), Stroke::new(1.0, edge), StrokeKind::Inside);
    // The buttons keep their frames, unlike in a menu.
    let popup = Popup::menu(&button).style(egui::style::StyleModifier::default());
    popup.close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        choose(ui, colour);
        more(ui);
    });
    button
}

/// A field and a strip to choose a colour in, right where it is.
pub fn choose(ui: &mut Ui, colour: &mut [u8; 3]) {
    // Black and grey have no hue of their own, so the last one is remembered.
    let id = ui.scope_id().with("hsv");
    let before: Option<Hsv> = ui.data(|data| data.get_temp(id));
    let mut hsv = before.filter(|hsv| to_rgb(*hsv) == *colour).unwrap_or_else(|| to_hsv(*colour));
    let outline = Stroke::new(1.0, look(ui).edge);

    let (field, response) = ui.allocate_exact_size(FIELD, Sense::click_and_drag());
    if let Some(at) = pressed(&response) {
        (hsv[1], hsv[2]) = (at.x, 1.0 - at.y);
    }
    let hue = solid(to_rgb([hsv[0], 1.0, 1.0]));
    let mut mesh = Mesh::default();
    shade(&mut mesh, field, [Color32::WHITE, hue, Color32::WHITE, hue]);
    shade(&mut mesh, field, [Color32::TRANSPARENT, Color32::TRANSPARENT, Color32::BLACK, Color32::BLACK]);
    ui.painter().add(Shape::mesh(mesh));
    ui.painter().rect_stroke(field, 0.0, outline, StrokeKind::Outside);

    let (strip, response) = ui.allocate_exact_size(STRIP, Sense::click_and_drag());
    if let Some(at) = pressed(&response) {
        // The right end is the same red as the left one.
        hsv[0] = at.x.min(0.9999);
    }
    let mut mesh = Mesh::default();
    for part in 0..6 {
        let x = |part: i32| strip.left() + strip.width() * part as f32 / 6.0;
        let [from, to] = [part, part + 1].map(|part| solid(to_rgb([part as f32 / 6.0, 1.0, 1.0])));
        let place = Rect::from_min_max(pos2(x(part), strip.top()), pos2(x(part + 1), strip.bottom()));
        shade(&mut mesh, place, [from, to, from, to]);
    }
    ui.painter().add(Shape::mesh(mesh));
    ui.painter().rect_stroke(strip, 0.0, outline, StrokeKind::Outside);

    *colour = to_rgb(hsv);
    ui.data_mut(|data| data.insert_temp(id, hsv));
    let ring = |at: Pos2, fill: [u8; 3]| {
        ui.painter().circle(at, 7.0, solid(fill), Stroke::new(2.0, Color32::WHITE));
        ui.painter().circle_stroke(at, 8.0, Stroke::new(1.0, Color32::BLACK));
    };
    ring(field.min + field.size() * vec2(hsv[1], 1.0 - hsv[2]), *colour);
    ring(pos2(strip.left() + strip.width() * hsv[0], strip.center().y), to_rgb([hsv[0], 1.0, 1.0]));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_survive_being_chosen() {
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(17) {
                for b in (0..=255).step_by(5) {
                    let colour = [r, g, b].map(|v| v as u8);
                    assert_eq!(to_rgb(to_hsv(colour)), colour);
                }
            }
        }
        assert_eq!(to_rgb([0.5, 1.0, 1.0]), [0, 255, 255]);
    }
}
