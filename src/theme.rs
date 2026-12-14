//! The colours of the window: the ready-made themes, and the ones people make.

use eframe::egui::{
    self, Color32, Context, Painter, Rect, Response, Sense, Stroke, StrokeKind, Theme, ThemePreference, Ui, pos2, vec2,
};

use crate::look::{self, Look};

/// Which theme is used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Chosen {
    /// Dark or light, like the rest of Windows.
    Windows,
    /// One of `READY`.
    Ready(usize),
    /// One of those in the settings.
    Own(usize),
}

#[rustfmt::skip]
pub const READY: [(&str, Look); 11] = [
    ("Dark grey", colours([
        0x26272B, 0x2B2C31, 0x3B3D42, 0x3A3C42, 0x4A4D55, 0xE6E7EA, 0xA3A6AE, 0x2FB6F0, 0x06202C, 0x1D3442, 0x32343A,
        0xF25AA6, 0x747781, 0xD5D7DC, 0x191A1D, 0x0778B0, 0x4FC8FA,
    ])),
    ("Light", colours([
        0xF5F5F4, 0xFBFBFA, 0xC3C5C7, 0xD2D4D5, 0xB9BCBF, 0x1B1D1F, 0x5A5E63, 0x0A66A8, 0xFFFFFF, 0xD7E7F3, 0xE5E7E8,
        0xC8005F, 0x82868A, 0x3A3D40, 0xFFFFFF, 0x0778B0, 0x4FC8FA,
    ])),
    ("Ink black", colours([
        0x0E0F10, 0x131416, 0x1D1E20, 0x26282B, 0x3A3D41, 0xF0F1F2, 0x9A9DA3, 0x19B5F5, 0x03202C, 0x0C2A38, 0x1C1E21,
        0xFF5BA8, 0x6B6F76, 0xE8E9EB, 0x060607, 0x0778B0, 0x4FC8FA,
    ])),
    ("Magenta", colours([
        0x232326, 0x28282C, 0x38383C, 0x37373B, 0x4A4A50, 0xEAEAEC, 0xA5A5AB, 0xFF4FA3, 0x2B0418, 0x432033, 0x303034,
        0xFFC93C, 0x75757C, 0xD8D8DC, 0x18181A, 0xC4106A, 0xFF74B7,
    ])),
    ("Amber", colours([
        0x24221F, 0x292723, 0x3A3834, 0x38352F, 0x4D493F, 0xEDE9E1, 0xABA498, 0xFFB224, 0x2A1B00, 0x3F3113, 0x302D28,
        0xFF6F8E, 0x7C766A, 0xDDD8CD, 0x191715, 0xA86200, 0xFFB224,
    ])),
    ("Midnight", colours([
        0x141B2B, 0x182033, 0x26304A, 0x26314A, 0x3A486A, 0xE4EAF6, 0x9AA7C2, 0x6AA8FF, 0x06162F, 0x1E335C, 0x1D2740,
        0xFF7A9E, 0x66769A, 0xCBD6EE, 0x0C111D, 0x1F5FC4, 0x6AA8FF,
    ])),
    ("Darkroom green", colours([
        0x17211D, 0x1B2722, 0x2B3833, 0x293630, 0x3F5048, 0xE5EDE8, 0x9DADA4, 0x4FE0A0, 0x042516, 0x17402F, 0x202D27,
        0xFF8A5C, 0x6C7F75, 0xCFDDD5, 0x0E1512, 0x08794B, 0x4FE0A0,
    ])),
    ("No colour", colours([
        0x1F1F20, 0x242425, 0x343435, 0x333335, 0x4B4B4D, 0xEDEDED, 0xA2A2A4, 0xF2F2F2, 0x141414, 0x3D3D40, 0x2C2C2E,
        0xFF5C5C, 0x77777A, 0xD8D8D8, 0x141415, 0x161616, 0xFFFFFF,
    ])),
    ("Plum", colours([
        0x211A29, 0x271F31, 0x382F44, 0x372D43, 0x50435F, 0xEEE8F3, 0xAFA3BC, 0xC79BFF, 0x1E0B38, 0x3E2C58, 0x2D2438,
        0xFF9A5C, 0x7F7090, 0xDED3E8, 0x16111C, 0x6F37C4, 0xC79BFF,
    ])),
    ("Mid grey", colours([
        0x4A4C50, 0x525458, 0x6A6C70, 0x5F6166, 0x767980, 0xF7F7F8, 0xCDCFD3, 0x7FD4FF, 0x06222F, 0x35566A, 0x585A5F,
        0xFFB3D6, 0xA5A8AE, 0xF0F0F1, 0x37393C, 0x0778B0, 0x7FD4FF,
    ])),
    ("Light table", colours([
        0x1B1C1F, 0x1F2023, 0xAEB1B5, 0x303237, 0x44474D, 0xEAEBED, 0xA0A3A9, 0xFF7A45, 0x2B0E02, 0x45261A, 0x2A2B2F,
        0xFF5BA8, 0x73767E, 0x3A3D40, 0x121315, 0xC84A12, 0xFF7A45,
    ])),
];
const DARK: usize = 0;
const LIGHT: usize = 1;

/// In the order of the fields.
const fn colours(hex: [u32; 17]) -> Look {
    const fn rgb(hex: u32) -> Color32 {
        Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
    }
    Look {
        panel: rgb(hex[0]),
        header: rgb(hex[1]),
        board: rgb(hex[2]),
        line: rgb(hex[3]),
        edge: rgb(hex[4]),
        ink: rgb(hex[5]),
        soft: rgb(hex[6]),
        accent: rgb(hex[7]),
        on_accent: rgb(hex[8]),
        chosen: rgb(hex[9]),
        row: rgb(hex[10]),
        streak: rgb(hex[11]),
        rail: rgb(hex[12]),
        marks: rgb(hex[13]),
        field: rgb(hex[14]),
        on_sheet: [rgb(hex[15]), rgb(hex[16])],
    }
}

/// A theme someone made. The other colours are worked out from these.
#[derive(Clone, Debug, PartialEq)]
pub struct Own {
    pub name: String,
    /// As in `PARTS`.
    pub colours: [[u8; 3]; 5],
}

/// What the colours of `Own` are for.
pub const PARTS: [(&str, &str); 5] = [
    ("Panels", "The sides and the top. The rest of the window follows this one"),
    ("Around the sheet", "Grey is best here. Other colours change how your artwork looks"),
    ("Text", "All text"),
    ("Highlight", "The save button, ticks, and what is chosen"),
    ("Bad bleed", "The number of logos with bad bleed"),
];
pub const LONGEST_NAME: usize = 24;

type Rgb = [f32; 3];

const BLACK: Rgb = [0.0; 3];
const WHITE: Rgb = [255.0; 3];

fn mix(a: Rgb, b: Rgb, much: f32) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * much)
}

/// How bright it looks, from 0 to 1.
fn brightness(colour: Rgb) -> f32 {
    let [r, g, b] = colour.map(|v| v / 255.0).map(|v| match v {
        v if v <= 0.04045 => v / 12.92,
        v => ((v + 0.055) / 1.055).powf(2.4),
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// How well one shows on the other, from 1 to 21.
fn contrast(a: Rgb, b: Rgb) -> f32 {
    let [a, b] = [a, b].map(brightness);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Black or white, whichever shows best on this.
fn opposite(colour: Rgb) -> Rgb {
    if contrast(colour, WHITE) > contrast(colour, BLACK) { WHITE } else { BLACK }
}

/// The colour, as much closer to black or white as it takes to show on this.
fn until_clear(colour: Rgb, on: Rgb, wanted: f32) -> Rgb {
    let mut steps = (0..=20).map(|step| mix(colour, opposite(on), step as f32 / 20.0));
    steps.find(|&colour| contrast(colour, on) >= wanted).unwrap_or(opposite(on))
}

impl Own {
    /// One that starts as a copy.
    pub fn from_look(name: String, look: &Look) -> Self {
        let colours = [look.panel, look.board, look.ink, look.accent, look.streak].map(|c| [c.r(), c.g(), c.b()]);
        Self { name, colours }
    }

    pub fn look(&self) -> Look {
        let [panel, board, ink, accent, streak] = self.colours.map(|colour| colour.map(f32::from));
        let dark = brightness(panel) < brightness(ink);
        let between = |much| mix(panel, ink, much);
        let colour = |[r, g, b]: Rgb| Color32::from_rgb(r.round() as u8, g.round() as u8, b.round() as u8);
        // Grey would look like the one under the pointer.
        let grey = accent.iter().all(|v| (v - accent[0]).abs() < 24.0);
        let on_sheet = |sheet, wanted| until_clear(if grey { opposite(sheet) } else { accent }, sheet, wanted);
        Look {
            panel: colour(panel),
            header: colour(if dark { between(0.025) } else { mix(panel, WHITE, 0.5) }),
            board: colour(board),
            line: colour(between(0.1)),
            edge: colour(between(0.19)),
            ink: colour(ink),
            soft: colour(between(0.64)),
            accent: colour(accent),
            on_accent: colour(mix(opposite(accent), accent, 0.08)),
            chosen: colour(mix(panel, accent, 0.2)),
            row: colour(between(0.065)),
            streak: colour(streak),
            rail: colour(between(0.42)),
            marks: colour(mix(board, opposite(board), 0.8)),
            field: colour(if dark { mix(panel, BLACK, 0.35) } else { mix(panel, WHITE, 0.8) }),
            on_sheet: [on_sheet([221.0; 3], 3.6), on_sheet([32.0; 3], 6.0)].map(colour),
        }
    }

    /// What is hard to see with these colours.
    pub fn problem(&self) -> Option<&'static str> {
        let [panel, _, ink, accent, streak] = self.colours.map(|colour| colour.map(f32::from));
        match () {
            () if contrast(ink, panel) < 4.5 => Some("The text is hard to read on the panels."),
            () if contrast(accent, panel) < 2.0 => Some("The highlight is hard to see on the panels."),
            () if contrast(streak, panel) < 3.0 => Some("The bad bleed colour is hard to see on the panels."),
            () => None,
        }
    }

    /// For the settings file.
    pub fn to_text(&self) -> String {
        format!("{} {}", self.colours.map(to_hex).join(" "), self.name)
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let mut parts = text.splitn(6, ' ');
        let mut colours = [[0; 3]; 5];
        for colour in &mut colours {
            *colour = from_hex(parts.next()?)?;
        }
        let name = parts.next()?.chars().filter(|c| !c.is_control()).take(LONGEST_NAME).collect();
        Some(Self { name, colours })
    }
}

pub fn to_hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

pub fn from_hex(text: &str) -> Option<[u8; 3]> {
    let text = text.trim().trim_start_matches('#');
    if text.len() != 6 || !text.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let all = u32::from_str_radix(text, 16).ok()?;
    Some([(all >> 16) as u8, (all >> 8) as u8, all as u8])
}

impl Chosen {
    pub fn name(self, own: &[Own]) -> String {
        match self {
            Self::Windows => "Like Windows".into(),
            Self::Ready(at) => READY[at].0.into(),
            Self::Own(at) => match own.get(at).map(|own| own.name.trim()) {
                None | Some("") => "No name".into(),
                Some(name) => name.into(),
            },
        }
    }

    /// For when Windows is dark, and when it is light.
    pub fn looks(self, own: &[Own]) -> [Look; 2] {
        match self {
            Self::Ready(at) => [READY[at].1; 2],
            Self::Own(at) if at < own.len() => [own[at].look(); 2],
            _ => [READY[DARK].1, READY[LIGHT].1],
        }
    }
}

/// Uses these colours from now on. Does nothing if it already does.
pub fn wear(ctx: &Context, chosen: Chosen, own: &[Own]) {
    let looks = chosen.looks(own);
    let (like, title) = match chosen {
        Chosen::Windows => (ThemePreference::System, egui::SystemTheme::SystemDefault),
        _ if looks[0].is_dark() => (ThemePreference::Dark, egui::SystemTheme::Dark),
        _ => (ThemePreference::Light, egui::SystemTheme::Light),
    };
    let id = egui::Id::unique("worn theme");
    let worn = ctx.data(|data| data.get_temp::<([Look; 2], ThemePreference)>(id));
    if worn == Some((looks, like)) {
        return;
    }
    ctx.data_mut(|data| data.insert_temp(id, (looks, like)));
    look::dress(ctx, Theme::Dark, looks[0]);
    look::dress(ctx, Theme::Light, looks[1]);
    ctx.set_theme(like);
    // The bar with the name of the program too.
    if worn.map_or(like != ThemePreference::System, |(_, before)| before != like) {
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(title));
    }
    ctx.request_repaint();
}

/// A theme to click, with a small picture of it. There are two `looks` for the one
/// that can be dark or light.
pub fn card(ui: &mut Ui, width: f32, name: &str, looks: &[Look], chosen: bool) -> Response {
    let picture = vec2(width, (width * 0.6).round());
    let (place, response) = ui.allocate_exact_size(picture + vec2(0.0, 26.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, chosen, name));
    let picture = Rect::from_min_size(place.min, picture);
    for (at, look) in looks.iter().enumerate() {
        let mut part = picture;
        part.min.x += picture.width() * at as f32 / looks.len() as f32;
        sample(&ui.painter().with_clip_rect(part.intersect(ui.clip_rect())), picture, look);
    }
    let look = look::look(ui);
    let bright = response.hovered() || response.has_focus();
    let line = match (chosen, bright) {
        (true, _) => Stroke::new(2.0, look.accent),
        (false, true) => Stroke::new(1.0, look.ink),
        (false, false) => Stroke::new(1.0, look.edge),
    };
    ui.painter().rect_stroke(picture, 0.0, line, StrokeKind::Outside);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let ink = if chosen || bright { look.ink } else { look.soft };
    let mut text = egui::text::LayoutJob::simple_singleline(name.into(), font, ink);
    text.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let text = ui.painter().layout_job(text);
    ui.painter().galley(picture.left_bottom() + vec2(0.0, 6.0), text, ink);
    response
}

/// A small picture of the window in these colours.
pub fn sample(painter: &Painter, place: Rect, look: &Look) {
    let at = |x: f32, y: f32| place.min + place.size() * vec2(x, y);
    let part = |x: f32, y: f32, to_x: f32, to_y: f32| Rect::from_min_max(at(x, y), at(to_x, to_y));
    let thick = (place.height() / 45.0).max(1.0);
    let fill = |rect: Rect, colour: Color32| {
        painter.rect_filled(rect, 0.0, colour);
    };
    let frame = |rect: Rect, colour: Color32| {
        painter.rect_stroke(rect, 0.0, Stroke::new(1.0, colour), StrokeKind::Inside);
    };
    let dash = |x: f32, y: f32, to_x: f32, colour: Color32| {
        fill(Rect::from_min_max(at(x, y), at(to_x, y) + vec2(0.0, thick)), colour);
    };
    fill(place, look.panel);
    fill(part(0.24, 0.0, 0.76, 1.0), look.board);
    fill(part(0.0, 0.0, 1.0, 0.13), look.header);
    fill(Rect::from_min_max(at(0.0, 0.13), at(1.0, 0.13) + vec2(0.0, 1.0)), look.line);
    dash(0.03, 0.055, 0.12, look.ink);
    dash(0.03, 0.115, 0.12, look.accent);
    fill(part(0.4, 0.035, 0.49, 0.1), look.chosen);
    frame(part(0.4, 0.035, 0.49, 0.1), look.accent);
    frame(part(0.51, 0.035, 0.6, 0.1), look.edge);
    // The files, and the button to save them.
    fill(part(0.02, 0.29, 0.22, 0.41), look.row);
    for (y, ink) in [(0.22, look.ink), (0.34, look.ink), (0.47, look.soft), (0.57, look.soft)] {
        dash(0.04, y, 0.16, ink);
    }
    fill(part(0.02, 0.84, 0.22, 0.95), look.accent);
    dash(0.09, 0.885, 0.15, look.on_accent);
    // The sheet, with artwork that has bleed.
    let sheet = part(0.32, 0.31, 0.68, 0.83);
    fill(sheet, Color32::from_gray(221));
    for (x, y) in [(sheet.left(), -1.0), (sheet.right(), 1.0)] {
        for (edge, up) in [(sheet.top(), -1.0), (sheet.bottom(), 1.0)] {
            let line = Stroke::new(1.0, look.marks);
            let corner = pos2(x, edge);
            painter.line_segment([corner + vec2(0.0, up * thick * 2.0), corner + vec2(0.0, up * thick * 5.0)], line);
            painter.line_segment([corner + vec2(y * thick * 2.0, 0.0), corner + vec2(y * thick * 5.0, 0.0)], line);
        }
    }
    let art = part(0.42, 0.46, 0.58, 0.68);
    painter.rect_filled(art.expand(thick * 2.0), thick * 2.0, Color32::from_rgb(0xF0, 0xA6, 0xC6));
    fill(art, Color32::from_rgb(0x5A, 0x16, 0x32));
    // The bad bleed.
    dash(0.79, 0.21, 0.88, look.ink);
    dash(0.93, 0.21, 0.97, look.streak);
    fill(part(0.79, 0.29, 0.97, 0.5), Color32::from_gray(221));
    frame(part(0.79, 0.57, 0.87, 0.65), look.edge);
    dash(0.79, 0.74, 0.97, look.rail);
    fill(Rect::from_center_size(at(0.88, 0.74) + vec2(0.0, thick / 2.0), vec2(2.0, 5.0) * thick), look.ink);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_can_be_read() {
        let on = |a: Color32, b: Color32| contrast([a.r(), a.g(), a.b()].map(f32::from), [b.r(), b.g(), b.b()].map(f32::from));
        for (name, ready) in READY {
            // Also when it is the start of one that someone makes.
            let own = Own::from_look(name.into(), &ready);
            assert_eq!(own.problem(), None, "{name}");
            for look in [ready, own.look()] {
                assert!(on(look.ink, look.panel) > 7.0 && on(look.ink, look.chosen) > 5.0, "{name}");
                assert!(on(look.soft, look.panel) > 3.9 && on(look.on_accent, look.accent) > 4.5, "{name}");
                assert!(on(look.marks, look.board) > 3.5, "{name}");
                assert!(on(look.on_sheet[0], Color32::from_gray(221)) > 3.4, "{name}");
                assert!(on(look.on_sheet[1], Color32::from_gray(32)) > 5.0, "{name}");
                assert_eq!(look.is_dark(), name != "Light");
            }
        }
    }

    #[test]
    fn own_themes_survive_the_settings_file() {
        let colours = [[1, 2, 3], [255, 0, 16], [9, 9, 9], [0; 3], [200, 100, 50]];
        let own = Own { name: "Blå | = natt".into(), colours };
        assert_eq!(Own::from_text(&own.to_text()), Some(own));
        for wrong in ["", "#010203 #010203", "#01020G #010203 #010203 #010203 #010203 x", "æøå"] {
            assert_eq!(Own::from_text(wrong), None);
        }
        assert_eq!(from_hex(" ec1e8c "), Some([0xEC, 0x1E, 0x8C]));
        assert_eq!(from_hex("#fff"), None);
    }

    #[test]
    fn unreadable_colours_are_pointed_out() {
        let grey = Own { name: String::new(), colours: [[90; 3], [60; 3], [110; 3], [255, 200, 0], [255; 3]] };
        assert!(grey.problem().is_some());
    }
}
