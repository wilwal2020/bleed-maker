//! How the window looks: the colours, the fonts, and the parts that are drawn by
//! hand. It is made to look like the artboard of a drawing program.

use std::{path::Path, sync::Arc};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Layout, Painter, Rect,
    Response, RichText, Sense, Shape, Slider, Stroke, TextStyle, Ui, UiBuilder, Vec2,
    style::HandleShape, vec2,
};

use crate::sheet::DPI;

pub struct Look {
    pub panel: Color32,
    pub header: Color32,
    /// Around the sheet.
    pub board: Color32,
    /// Between parts of the window, and around buttons.
    pub line: Color32,
    pub edge: Color32,
    pub ink: Color32,
    pub soft: Color32,
    pub accent: Color32,
    /// Text on the accent colour.
    pub on_accent: Color32,
    /// Behind something that is chosen, and behind a row of a list.
    pub chosen: Color32,
    pub row: Color32,
    pub streak: Color32,
    pub rail: Color32,
    /// The crop marks.
    pub marks: Color32,
    pub field: Color32,
}

const DARK: Look = Look {
    panel: Color32::from_rgb(0x26, 0x27, 0x2B),
    header: Color32::from_rgb(0x2B, 0x2C, 0x31),
    board: Color32::from_rgb(0x3B, 0x3D, 0x42),
    line: Color32::from_rgb(0x3A, 0x3C, 0x42),
    edge: Color32::from_rgb(0x4A, 0x4D, 0x55),
    ink: Color32::from_rgb(0xE6, 0xE7, 0xEA),
    soft: Color32::from_rgb(0xA3, 0xA6, 0xAE),
    accent: Color32::from_rgb(0x2F, 0xB6, 0xF0),
    on_accent: Color32::from_rgb(0x06, 0x20, 0x2C),
    chosen: Color32::from_rgb(0x1D, 0x34, 0x42),
    row: Color32::from_rgb(0x32, 0x34, 0x3A),
    streak: Color32::from_rgb(0xF2, 0x5A, 0xA6),
    rail: Color32::from_rgb(0x74, 0x77, 0x81),
    marks: Color32::from_rgb(0xD5, 0xD7, 0xDC),
    field: Color32::from_rgb(0x19, 0x1A, 0x1D),
};

const LIGHT: Look = Look {
    panel: Color32::from_rgb(0xF5, 0xF5, 0xF4),
    header: Color32::from_rgb(0xFB, 0xFB, 0xFA),
    board: Color32::from_rgb(0xC3, 0xC5, 0xC7),
    line: Color32::from_rgb(0xD2, 0xD4, 0xD5),
    edge: Color32::from_rgb(0xB9, 0xBC, 0xBF),
    ink: Color32::from_rgb(0x1B, 0x1D, 0x1F),
    soft: Color32::from_rgb(0x5A, 0x5E, 0x63),
    accent: Color32::from_rgb(0x0A, 0x66, 0xA8),
    on_accent: Color32::WHITE,
    chosen: Color32::from_rgb(0xD7, 0xE7, 0xF3),
    row: Color32::from_rgb(0xE5, 0xE7, 0xE8),
    streak: Color32::from_rgb(0xC8, 0x00, 0x5F),
    rail: Color32::from_rgb(0x82, 0x86, 0x8A),
    marks: Color32::from_rgb(0x3A, 0x3D, 0x40),
    field: Color32::WHITE,
};

/// Brightness of what is see-through, from 0 to 1, until it is changed.
pub const BACKDROP: f32 = 0.89;

/// The two greys of the squares behind a sheet.
pub fn backdrop(brightness: f32) -> [u8; 2] {
    let dark = (brightness * 238.0).round() as u8;
    [dark, dark + 17]
}

/// Their average, for behind something small.
pub fn flat_backdrop(brightness: f32) -> Color32 {
    Color32::from_gray(backdrop(brightness)[0] + 8)
}

/// What shows up on a background this bright: for the chosen logo, and for the one
/// under the pointer.
pub fn on_backdrop(brightness: f32) -> [Color32; 2] {
    if brightness > 0.55 {
        [Color32::from_rgb(0x07, 0x78, 0xB0), Color32::from_gray(90)]
    } else {
        [Color32::from_rgb(0x4F, 0xC8, 0xFA), Color32::from_gray(225)]
    }
}

pub fn look(ui: &Ui) -> &'static Look {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

const BOLD: &str = "bold";
const BIG: &str = "big";

/// The bolder kind of letters, for headings and the most important button.
pub fn bold(text: &str, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, FontFamily::Name(BOLD.into())))
}

/// Numbers, in letters that are all as wide.
pub fn number(text: impl Into<String>) -> RichText {
    RichText::new(text).text_style(TextStyle::Monospace)
}

pub fn set_style(ctx: &egui::Context) {
    // These come with Windows. The built-in fonts stay as the fallback.
    let mut fonts = FontDefinitions::default();
    let windows = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let usual = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    fonts.families.insert(FontFamily::Name(BOLD.into()), usual);
    let wanted = [
        ("segoeui.ttf", vec![FontFamily::Proportional, FontFamily::Name(BOLD.into())]),
        ("seguisb.ttf", vec![FontFamily::Name(BOLD.into())]),
        ("consola.ttf", vec![FontFamily::Monospace]),
    ];
    for (file, families) in wanted {
        if let Ok(bytes) = std::fs::read(Path::new(&windows).join("Fonts").join(file)) {
            // Consolas sits higher on its line than the other letters.
            let y_offset_factor = if file == "consola.ttf" { 0.17 } else { 0.0 };
            let data = FontData::from_owned(bytes).tweak(FontTweak { y_offset_factor, ..Default::default() });
            fonts.font_data.insert(file.into(), Arc::new(data));
            for family in families {
                fonts.families.entry(family).or_default().insert(0, file.into());
            }
        }
    }
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|style| {
        use TextStyle::{Body, Button, Monospace, Small};
        for (kind, size) in [(Body, 13.5), (Button, 13.5), (Small, 11.5)] {
            style.text_styles.insert(kind, FontId::proportional(size));
        }
        style.text_styles.insert(Monospace, FontId::monospace(12.0));
        style.text_styles.insert(TextStyle::Name(BIG.into()), FontId::monospace(25.0));
        style.spacing.button_padding = vec2(12.0, 6.0);
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.icon_width = 14.0;
        style.spacing.icon_spacing = 8.0;

        let visuals = &mut style.visuals;
        let look = if visuals.dark_mode { &DARK } else { &LIGHT };
        let widgets = &mut visuals.widgets;
        let line = |colour| Stroke::new(1.0, colour);
        for (state, fill, edge) in [
            (&mut widgets.inactive, Color32::TRANSPARENT, look.edge),
            (&mut widgets.hovered, look.row, look.rail),
            (&mut widgets.active, look.chosen, look.accent),
            (&mut widgets.open, look.row, look.rail),
        ] {
            state.weak_bg_fill = fill;
            state.bg_fill = look.field;
            state.bg_stroke = line(edge);
            state.fg_stroke = line(look.ink);
            state.corner_radius = CornerRadius::same(2);
            state.expansion = 0.0;
        }
        widgets.noninteractive.fg_stroke = line(look.ink);
        widgets.noninteractive.bg_stroke = line(look.line);
        visuals.panel_fill = look.panel;
        visuals.extreme_bg_color = look.field;
        visuals.faint_bg_color = look.row;
        visuals.weak_text_color = Some(look.soft);
        visuals.selection.bg_fill = look.chosen;
        visuals.selection.stroke = line(look.ink);
        visuals.window_fill = look.header;
        visuals.window_stroke = line(look.edge);
        visuals.window_corner_radius = CornerRadius::same(3);
        visuals.menu_corner_radius = CornerRadius::same(3);
    });
}

// ------------------------------------------------------------------- controls

/// One of the two big parts of the program, as a tab in the header.
pub fn tab(ui: &mut Ui, text: &str, chosen: bool) -> Response {
    let look = look(ui);
    let font = TextStyle::Button.resolve(ui.style());
    let text_size = ui.painter().layout_no_wrap(text.into(), font.clone(), look.ink).size();
    let size = vec2(text_size.x, ui.available_height());
    let (place, response) = ui.allocate_exact_size(size, Sense::click());
    let bright = chosen || response.hovered() || response.has_focus();
    let ink = if bright { look.ink } else { look.soft };
    ui.painter().text(place.center(), Align2::CENTER_CENTER, text, font, ink);
    if chosen {
        let line = Rect::from_min_max(place.left_bottom() - vec2(0.0, 2.0), place.right_bottom());
        ui.painter().rect_filled(line, 0.0, look.accent);
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, chosen, text));
    response
}

/// A button that stays down.
pub fn choice(ui: &mut Ui, text: &str, chosen: bool) -> Response {
    ui.scope(|ui| {
        if chosen {
            let accent = Stroke::new(1.0, look(ui).accent);
            let widgets = &mut ui.visuals_mut().widgets;
            (widgets.inactive.bg_stroke, widgets.hovered.bg_stroke) = (accent, accent);
        }
        ui.add(egui::Button::selectable(chosen, text).frame_when_inactive(true))
    })
    .inner
}

/// What to show on the sheet, in the middle of the header.
pub fn choices<T: Copy + PartialEq>(ui: &mut Ui, now: &mut T, all: &[(T, &str, String)]) {
    let font = TextStyle::Button.resolve(ui.style());
    let (padding, gap) = (ui.spacing().button_padding.x * 2.0, ui.spacing().item_spacing.x);
    let wide = |text: &str| ui.painter().layout_no_wrap(text.into(), font.clone(), Color32::WHITE).size().x + padding;
    let width = all.iter().map(|(_, text, _)| wide(text) + gap).sum::<f32>() - gap;
    let whole = ui.max_rect();
    let place = Rect::from_center_size(whole.center(), vec2(width + 2.0, whole.height()));
    let layout = Layout::left_to_right(egui::Align::Center);
    let ui = &mut ui.new_child(UiBuilder::new().max_rect(place).layout(layout));
    for (what, text, hint) in all {
        let button = choice(ui, text, now == what);
        let button = if hint.is_empty() { button } else { button.on_hover_text(hint) };
        if button.clicked() {
            *now = *what;
        }
    }
}

/// A square to tick.
pub fn tick(ui: &mut Ui, on: &mut bool, text: &str) -> Response {
    ui.scope(|ui| {
        let look = look(ui);
        let widgets = &mut ui.visuals_mut().widgets;
        for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active] {
            state.bg_stroke.color = if *on { look.accent } else { look.rail };
            if *on {
                state.bg_fill = look.accent;
                state.fg_stroke = Stroke::new(2.0, look.on_accent);
            }
        }
        ui.add(egui::Checkbox::new(on, RichText::new(text).color(look.ink)))
    })
    .inner
}

/// A thin line with a handle to slide.
pub fn slide(ui: &mut Ui, slider: Slider, width: f32) -> Response {
    ui.scope(|ui| {
        let look = look(ui);
        ui.spacing_mut().slider_width = width;
        ui.spacing_mut().slider_rail_height = 2.0;
        ui.spacing_mut().interact_size.y = 20.0;
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.bg_fill = look.rail;
        // The handle is drawn as an outline that is thick enough to fill it.
        widgets.inactive.fg_stroke = Stroke::new(5.0, look.ink);
        widgets.hovered.fg_stroke = Stroke::new(5.0, look.accent);
        widgets.active.fg_stroke = Stroke::new(5.0, look.accent);
        ui.add(slider.handle_shape(HandleShape::Rect { aspect_ratio: 0.55 }))
    })
    .inner
}

/// The slider for how bright the see-through parts are. From right to left, as
/// that side of the header.
pub fn backdrop_slider(ui: &mut Ui, brightness: &mut f32) -> Response {
    const ABOUT: &str = "How bright the see-through background is";
    let slider = slide(ui, Slider::new(brightness, 0.0..=1.0).show_value(false), 84.0).on_hover_text(ABOUT);
    slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, ABOUT));
    let (place, icon) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
    icon.on_hover_text(ABOUT);
    let [dark, light] = backdrop(*brightness).map(Color32::from_gray);
    ui.painter().rect_filled(place, 0.0, light);
    for corner in [place.min, place.center()] {
        ui.painter().rect_filled(Rect::from_min_size(corner, place.size() / 2.0), 0.0, dark);
    }
    ui.painter().rect_stroke(place, 0.0, Stroke::new(1.0, look(ui).rail), egui::StrokeKind::Outside);
    slider
}

/// A small button on top of a picture, to go to where it came from.
pub fn open_button(ui: &Ui, place: Rect, about: &str) -> Response {
    let response = ui.interact(place, ui.scope_id().with("open"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, about));
    let look = look(ui);
    let bright = response.hovered() || response.has_focus();
    let edge = Stroke::new(1.0, if bright { look.accent } else { look.edge });
    ui.painter().rect(place, 2.0, look.header, edge, egui::StrokeKind::Inside);
    // A box with an arrow out of its corner.
    let ink = Stroke::new(1.5, if bright { look.accent } else { look.ink });
    let at = |x: f32, y: f32| place.center() + vec2(x, y);
    let lines = [
        vec![at(-0.5, -4.5), at(-5.0, -4.5), at(-5.0, 5.0), at(4.5, 5.0), at(4.5, 0.5)],
        vec![at(2.0, -5.5), at(5.5, -5.5), at(5.5, -2.0)],
        vec![at(5.5, -5.5), at(-0.5, 0.5)],
    ];
    ui.painter().extend(lines.map(|line| Shape::line(line, ink)));
    response.on_hover_text(about).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A field with a big number, without a border until it is pointed at.
pub fn big_number(ui: &mut Ui, field: egui::DragValue) -> Response {
    ui.scope(|ui| {
        ui.style_mut().drag_value_text_style = TextStyle::Name(BIG.into());
        ui.spacing_mut().button_padding = vec2(5.0, 1.0);
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::NONE;
        ui.add(field)
    })
    .inner
}

/// A line across the whole panel.
pub fn divider(ui: &mut Ui) {
    let (place, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(ui.clip_rect().x_range(), place.center().y, Stroke::new(1.0, look(ui).line));
}

// ------------------------------------------------------------------- artboard

/// The crop marks: how far they are from the sheet, and how long.
const MARK: [f32; 2] = [8.0, 24.0];
/// What the marks and the size of the sheet need around it.
pub const AROUND: f32 = MARK[0] + MARK[1] + 8.0;
/// Marks at the corners of the artwork, for where to cut.
pub fn crop_marks(painter: &Painter, sheet: Rect, colour: Color32) {
    let line = Stroke::new(1.0, colour);
    let [gap, long] = MARK;
    for (x, out_x) in [(sheet.left(), -1.0), (sheet.right(), 1.0)] {
        for (y, out_y) in [(sheet.top(), -1.0), (sheet.bottom(), 1.0)] {
            let corner = egui::pos2(x, y);
            for out in [vec2(out_x, 0.0), vec2(0.0, out_y)] {
                painter.line_segment([corner + out * gap, corner + out * (gap + long)], line);
            }
        }
    }
}

/// The corners of a frame.
pub fn corners(painter: &Painter, place: Rect, line: Stroke) {
    let long = 12.0f32.min(place.width() / 3.0).min(place.height() / 3.0);
    for (corner, x, y) in [
        (place.left_top(), long, long),
        (place.right_top(), -long, long),
        (place.right_bottom(), -long, -long),
        (place.left_bottom(), long, -long),
    ] {
        painter.add(Shape::line(vec![corner + vec2(0.0, y), corner, corner + vec2(x, 0.0)], line));
    }
}

/// The size of artwork of this many pixels.
pub fn in_millimetres(size: Vec2) -> String {
    let [width, height] = [size.x, size.y].map(|v| {
        let v = (v * 25.4 / DPI as f32 * 10.0).round() / 10.0;
        if (v - v.round()).abs() < 0.05 { format!("{v:.0}") } else { format!("{v:.1}") }
    });
    format!("{width} × {height} mm")
}
