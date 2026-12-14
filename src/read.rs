//! Turns the artwork PDF (from Illustrator, or saved by Photoshop) into a sheet
//! of pixels, keeping the ink values exactly as they are in the file.
//!
//! Anything this can't draw correctly is refused with a message instead of
//! being left out of the print without anyone noticing.

use std::{collections::HashSet, path::Path, sync::Arc};

use lopdf::{Dictionary, Document, Object, ObjectId, content::Content};
use rayon::prelude::*;
use tiny_skia::{FillRule, Mask, PathBuilder, Stroke};

use crate::{
    font::Font,
    image::{Picture, grey_ink, load_picture},
    sheet::{DPI, Pixel, Sheet, paint_over},
    vector::ink_from_rgb,
};

/// Registration marks: small shapes in the rich black of the sheet template.
const MARK_MAX_POINTS: f32 = 36.0;

pub type Result<T> = std::result::Result<T, String>;

/// Why something can't go on an RGB sheet.
pub const HAS_INKS: &str = "It has inks";

/// Red, green and blue become inks. They can also be kept, if nothing on the page
/// has inks.
pub fn read_sheet(file: &Path, keep_rgb: bool) -> Result<Sheet> {
    draw_sheet(file, keep_rgb, DPI).map(|drawn| drawn.sheet)
}

/// A page, and what it was made of.
pub struct Drawn {
    pub sheet: Sheet,
    /// Whether anything on it is sharp at any size.
    pub shapes: bool,
    /// Pixels per inch of the largest picture on it.
    pub picture_dpi: Option<f64>,
}

/// The same with another number of pixels per inch. Marks in a flat picture are only
/// set apart at the usual number.
pub fn draw_sheet(file: &Path, keep_rgb: bool, dpi: f64) -> Result<Drawn> {
    let doc = Document::load(file).map_err(|e| format!("Can't read this PDF ({e})"))?;
    let pages = doc.get_pages();
    if pages.len() != 1 {
        return Err(format!("This PDF has {} pages, it should have one", pages.len()));
    }
    let page_id = *pages.values().next().ok_or("This PDF has no pages")?;
    let page = doc.get_dictionary(page_id).map_err(bad)?;
    if inherited(&doc, page, b"Rotate").and_then(number).is_some_and(|r| r % 360.0 != 0.0) {
        return Err(unsupported("a rotated page"));
    }
    let edges = inherited(&doc, page, b"MediaBox").map(|o| numbers(&doc, o)).unwrap_or_default();
    let [a, b, c, d] = edges[..] else { return Err("This PDF has no page size".into()) };
    let (left, top) = (a.min(c), b.max(d));
    let unit = page.get(b"UserUnit").ok().and_then(number).unwrap_or(1.0);
    let scale = unit * dpi / 72.0;
    // Photoshop drops the part of a pixel left over at the edge.
    let pixels = |points: f64| (points * scale + 0.05).floor() as usize;
    let (width, height) = (pixels((c - a).abs()), pixels((d - b).abs()));
    if width == 0 || height == 0 || width * height > 400_000_000 {
        return Err("The page size of this PDF is not usable".into());
    }

    let resources = inherited(&doc, page, b"Resources").and_then(|r| r.as_dict().ok());
    let bytes = doc.get_page_content(page_id);
    let matrix = Matrix([scale, 0.0, 0.0, -scale, -left * scale, top * scale]);
    // Also tells whether there was anything with red, green and blue.
    let draw = |rgb: bool| -> Result<(Drawn, bool)> {
        let mut sheet = Sheet::new(width, height);
        (sheet.rgb, sheet.profile) = (rgb, resources.and_then(|r| profile(&doc, r, rgb)));
        let mut painter = Painter { doc: &doc, hidden: hidden_layers(&doc), sheet, depth: 0, was_rgb: false, dpi, shapes: false, largest: None };
        let (fill, line) = (Paint::new(rgb), Paint::new(rgb));
        let state = State { matrix, clip: None, fill, line, line_width: 1.0, text: TextState::default() };
        painter.run(&bytes, resources, state)?;
        let picture_dpi = painter.largest.map(|(_, dpi)| dpi);
        Ok((Drawn { sheet: painter.sheet, shapes: painter.shapes, picture_dpi }, painter.was_rgb))
    };
    if keep_rgb {
        match draw(true) {
            Ok((drawn, true)) => return Ok(drawn),
            Err(why) if why != HAS_INKS => return Err(why),
            _ => {}
        }
    }
    let (mut drawn, _) = draw(false)?;
    if drawn.sheet.marks.is_empty() && dpi == DPI {
        crate::marks::set_apart(&mut drawn.sheet);
    }
    Ok(drawn)
}

fn bad(e: lopdf::Error) -> String {
    format!("Can't read this PDF ({e})")
}

pub fn unsupported(what: &str) -> String {
    format!(
        "This file uses {what}, which can't be drawn exactly here. \
         Open it in Photoshop, save it as a PDF, and use that file instead"
    )
}

// ---------------------------------------------------------------- PDF lookup

pub fn resolve<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
    doc.dereference(object).map_or(object, |(_, o)| o)
}

pub fn get<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    dict.get(key).ok().map(|o| resolve(doc, o))
}

pub fn number(object: &Object) -> Option<f64> {
    match object {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(f64::from(*r)),
        _ => None,
    }
}

pub fn numbers(doc: &Document, object: &Object) -> Vec<f64> {
    let list = object.as_array().map(Vec::as_slice).unwrap_or_default();
    list.iter().filter_map(|o| number(resolve(doc, o))).collect()
}

fn inherited<'a>(doc: &'a Document, page: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    let mut node = page;
    for _ in 0..32 {
        if let Some(found) = get(doc, node, key) {
            return Some(found);
        }
        node = get(doc, node, b"Parent")?.as_dict().ok()?;
    }
    None
}

fn resource<'a>(
    doc: &'a Document,
    all: Option<&'a Dictionary>,
    group: &[u8],
    name: &[u8],
) -> Option<&'a Object> {
    get(doc, all?, group)?.as_dict().ok()?.get(name).ok()
}

fn profile(doc: &Document, resources: &Dictionary, rgb: bool) -> Option<Vec<u8>> {
    let name: &[u8] = if rgb { b"DefaultRGB" } else { b"DefaultCMYK" };
    let space = get(doc, get(doc, resources, b"ColorSpace")?.as_dict().ok()?, name)?;
    let stream = resolve(doc, space.as_array().ok()?.get(1)?).as_stream().ok()?;
    stream.get_plain_content().ok()
}

fn hidden_layers(doc: &Document) -> HashSet<ObjectId> {
    let find = || -> Option<HashSet<ObjectId>> {
        let all = get(doc, doc.catalog().ok()?, b"OCProperties")?.as_dict().ok()?;
        let default = get(doc, all, b"D")?.as_dict().ok()?;
        let ids = |dict: &Dictionary, key: &[u8]| -> Vec<ObjectId> {
            let list = get(doc, dict, key).and_then(|o| o.as_array().ok());
            list.map(|l| l.iter().filter_map(|o| o.as_reference().ok()).collect()).unwrap_or_default()
        };
        let mut hidden: HashSet<_> = ids(default, b"OFF").into_iter().collect();
        if get(doc, default, b"BaseState").and_then(|o| o.as_name().ok()) == Some(b"OFF") {
            hidden.extend(ids(all, b"OCGs"));
            for on in ids(default, b"ON") {
                hidden.remove(&on);
            }
        }
        Some(hidden)
    };
    find().unwrap_or_default()
}

// ------------------------------------------------------------------- drawing

/// The usual a b c d e f transform.
#[derive(Clone, Copy, Debug)]
pub struct Matrix(pub [f64; 6]);

impl Matrix {
    /// `self` first, then `after`.
    pub fn then(self, after: Self) -> Self {
        let ([a, b, c, d, e, f], [g, h, i, j, k, l]) = (self.0, after.0);
        Self([
            a * g + b * i,
            a * h + b * j,
            c * g + d * i,
            c * h + d * j,
            e * g + f * i + k,
            e * h + f * j + l,
        ])
    }

    pub fn apply(self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    pub fn inverse(self) -> Option<Self> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        (det.abs() > 1e-12).then(|| {
            Self([d / det, -b / det, -c / det, a / det, (c * f - d * e) / det, (b * e - a * f) / det])
        })
    }

    fn scale(self) -> f64 {
        let [a, b, c, d, ..] = self.0;
        (a * d - b * c).abs().sqrt()
    }
}

#[derive(Clone, Copy)]
enum Space {
    Cmyk,
    Gray,
    Rgb,
    /// A spot colour, given as the CMYK mix for none and for full ink.
    Spot([f32; 4], [f32; 4]),
    Other,
}

#[derive(Clone, Copy)]
struct Paint {
    space: Space,
    ink: [f32; 4],
    opacity: f32,
    /// For an RGB sheet.
    rgb: bool,
}

impl Paint {
    fn new(rgb: bool) -> Self {
        Self { space: Space::Gray, ink: grey_ink(0, rgb).map(f32::from), opacity: 1.0, rgb }
    }

    fn set(&mut self, values: &[f64]) -> Result<()> {
        if self.rgb && matches!(self.space, Space::Cmyk | Space::Spot(..)) {
            return Err(HAS_INKS.into());
        }
        self.ink = match (self.space, values) {
            (Space::Cmyk, &[c, m, y, k]) => [c, m, y, k].map(|v| v.clamp(0.0, 1.0) as f32 * 255.0),
            (Space::Gray, &[g]) => {
                let dark = (1.0 - g.clamp(0.0, 1.0)) as f32 * 255.0;
                if self.rgb { [dark, dark, dark, 0.0] } else { [0.0, 0.0, 0.0, dark] }
            }
            (Space::Rgb, &[r, g, b]) => {
                let rgb = [r, g, b].map(|v| v.clamp(0.0, 1.0) as f32);
                let [c, m, y] = rgb.map(|v| (1.0 - v) * 255.0);
                if self.rgb { [c, m, y, 0.0] } else { ink_from_rgb(rgb).map(f32::from) }
            }
            (Space::Spot(none, full), &[t]) => {
                std::array::from_fn(|i| (none[i] + (full[i] - none[i]) * t as f32) * 255.0)
            }
            _ => return Err(unsupported("a colour type other than CMYK or RGB")),
        };
        Ok(())
    }
}

#[derive(Clone)]
struct TextState {
    font: Option<Arc<Font>>,
    size: f64,
    char_space: f64,
    word_space: f64,
    stretch: f64,
    leading: f64,
    rise: f64,
    mode: i64,
    matrix: Matrix,
    line: Matrix,
}

const IDENTITY: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

impl Default for TextState {
    fn default() -> Self {
        Self {
            font: None,
            size: 0.0,
            char_space: 0.0,
            word_space: 0.0,
            stretch: 1.0,
            leading: 0.0,
            rise: 0.0,
            mode: 0,
            matrix: IDENTITY,
            line: IDENTITY,
        }
    }
}

impl TextState {
    fn next_line(&mut self, x: f64, y: f64) {
        self.line = Matrix([1.0, 0.0, 0.0, 1.0, x, y]).then(self.line);
        self.matrix = self.line;
    }
}

#[derive(Clone)]
struct State {
    matrix: Matrix,
    clip: Option<Arc<Mask>>,
    fill: Paint,
    line: Paint,
    line_width: f64,
    text: TextState,
}

struct Painter<'a> {
    doc: &'a Document,
    hidden: HashSet<ObjectId>,
    sheet: Sheet,
    depth: usize,
    /// Whether anything in it was RGB.
    was_rgb: bool,
    /// Pixels per inch.
    dpi: f64,
    shapes: bool,
    /// How much of the sheet the largest picture covers, and its pixels per inch.
    largest: Option<(f64, f64)>,
}

impl<'a> Painter<'a> {
    fn run(&mut self, bytes: &[u8], resources: Option<&'a Dictionary>, mut now: State) -> Result<()> {
        let content = Content::decode(bytes).map_err(bad)?;
        let mut saved: Vec<State> = Vec::new();
        let mut path = PathBuilder::new();
        let mut here = (0.0, 0.0);
        let mut new_clip: Option<FillRule> = None;
        // One entry per open marked section, true if it hides its contents.
        let mut sections: Vec<bool> = Vec::new();

        for op in &content.operations {
            let args = &op.operands;
            let n = |i: usize| {
                args.get(i)
                    .and_then(number)
                    .ok_or_else(|| format!("Can't read this PDF (damaged \"{}\" command)", op.operator))
            };
            let name = |i: usize| args.get(i).and_then(|o| o.as_name().ok()).unwrap_or_default();
            let values = || args.iter().filter_map(number).collect::<Vec<_>>();
            let visible = !sections.contains(&true);

            match op.operator.as_str() {
                "q" => saved.push(now.clone()),
                "Q" => now = saved.pop().unwrap_or(now),
                "cm" => {
                    now.matrix = Matrix([n(0)?, n(1)?, n(2)?, n(3)?, n(4)?, n(5)?]).then(now.matrix);
                }
                "w" => now.line_width = n(0)?,
                "gs" => {
                    self.graphics_state(resource(self.doc, resources, b"ExtGState", name(0)), &mut now)?;
                }

                // Shapes. Points are stored already moved to sheet pixels.
                "m" | "l" => {
                    here = (n(0)?, n(1)?);
                    let (x, y) = now.matrix.apply(here.0, here.1);
                    if op.operator == "m" {
                        path.move_to(x as f32, y as f32);
                    } else {
                        path.line_to(x as f32, y as f32);
                    }
                }
                "c" | "v" | "y" => {
                    let (a, b, end) = match op.operator.as_str() {
                        "c" => ((n(0)?, n(1)?), (n(2)?, n(3)?), (n(4)?, n(5)?)),
                        "v" => (here, (n(0)?, n(1)?), (n(2)?, n(3)?)),
                        _ => ((n(0)?, n(1)?), (n(2)?, n(3)?), (n(2)?, n(3)?)),
                    };
                    here = end;
                    let [a, b, end] =
                        [a, b, end].map(|(x, y)| now.matrix.apply(x, y)).map(|(x, y)| (x as f32, y as f32));
                    path.cubic_to(a.0, a.1, b.0, b.1, end.0, end.1);
                }
                "h" => path.close(),
                "re" => {
                    let (x, y, w, h) = (n(0)?, n(1)?, n(2)?, n(3)?);
                    here = (x, y);
                    add_box(&mut path, now.matrix, [x, y, x + w, y + h]);
                }
                "W" => new_clip = Some(FillRule::Winding),
                "W*" => new_clip = Some(FillRule::EvenOdd),
                "n" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "S" | "s" => {
                    let what = op.operator.as_str();
                    if matches!(what, "b" | "b*" | "s") {
                        path.close();
                    }
                    let Some(shape) = std::mem::replace(&mut path, PathBuilder::new()).finish() else {
                        if new_clip.take().is_some() {
                            now.clip = Some(Arc::new(self.empty_mask()?)); // nothing is visible
                        }
                        continue;
                    };
                    let rule = if what.ends_with('*') { FillRule::EvenOdd } else { FillRule::Winding };
                    if visible && matches!(what, "f" | "F" | "f*" | "B" | "B*" | "b" | "b*") {
                        self.fill(&shape, rule, now.fill, &now.clip)?;
                    }
                    if visible && matches!(what, "B" | "B*" | "b" | "b*" | "S" | "s") {
                        self.stroke(&shape, &now)?;
                    }
                    if let Some(rule) = new_clip.take() {
                        self.clip(&mut now, &shape, rule)?;
                    }
                }

                // Colours.
                "k" | "g" | "rg" | "cs" | "sc" | "scn" => {
                    self.colour(&mut now.fill, &op.operator, name(0), &values(), resources)?;
                }
                "K" | "G" | "RG" | "CS" | "SC" | "SCN" => {
                    self.colour(&mut now.line, &op.operator.to_lowercase(), name(0), &values(), resources)?;
                }

                // Text.
                "BT" => (now.text.matrix, now.text.line) = (IDENTITY, IDENTITY),
                "Tf" => {
                    now.text.size = n(1)?;
                    let font = resource(self.doc, resources, b"Font", name(0))
                        .and_then(|f| resolve(self.doc, f).as_dict().ok())
                        .ok_or("Can't read this PDF (missing font)")?;
                    now.text.font = Some(Arc::new(Font::load(self.doc, font)?));
                }
                "Tm" => {
                    now.text.line = Matrix([n(0)?, n(1)?, n(2)?, n(3)?, n(4)?, n(5)?]);
                    now.text.matrix = now.text.line;
                }
                "Td" => now.text.next_line(n(0)?, n(1)?),
                "TD" => {
                    now.text.leading = -n(1)?;
                    now.text.next_line(n(0)?, n(1)?);
                }
                "T*" => now.text.next_line(0.0, -now.text.leading),
                "TL" => now.text.leading = n(0)?,
                "Tc" => now.text.char_space = n(0)?,
                "Tw" => now.text.word_space = n(0)?,
                "Tz" => now.text.stretch = n(0)? / 100.0,
                "Ts" => now.text.rise = n(0)?,
                "Tr" => now.text.mode = n(0)? as i64,
                "Tj" | "TJ" | "'" | "\"" => {
                    if op.operator == "\"" {
                        (now.text.word_space, now.text.char_space) = (n(0)?, n(1)?);
                    }
                    if matches!(op.operator.as_str(), "'" | "\"") {
                        now.text.next_line(0.0, -now.text.leading);
                    }
                    let last = args.last().map(std::slice::from_ref).unwrap_or_default();
                    let parts = last.first().and_then(|o| o.as_array().ok()).map_or(last, Vec::as_slice);
                    self.text(parts, &mut now, visible)?;
                }

                // Layers.
                "BMC" => sections.push(false),
                "BDC" => {
                    let layer = (name(0) == b"OC")
                        .then(|| resource(self.doc, resources, b"Properties", name(1)))
                        .flatten();
                    sections.push(layer.is_some_and(|l| self.is_hidden(l)));
                }
                "EMC" => {
                    sections.pop();
                }

                "Do" if visible => {
                    let object = resource(self.doc, resources, b"XObject", name(0))
                        .ok_or("Can't read this PDF (missing picture)")?;
                    self.object(object, resources, &now)?;
                }
                "sh" if visible => return Err(unsupported("a gradient")),
                "BI" | "ID" | "EI" if visible => return Err(unsupported("an inline picture")),
                _ => {}
            }
        }
        Ok(())
    }

    fn is_hidden(&self, layer: &Object) -> bool {
        if layer.as_reference().is_ok_and(|id| self.hidden.contains(&id)) {
            return true;
        }
        // A group of layers shows while any one of them does.
        let Ok(dict) = resolve(self.doc, layer).as_dict() else { return false };
        match dict.get(b"OCGs") {
            Ok(Object::Reference(id)) if self.hidden.contains(id) => true,
            Ok(list) => resolve(self.doc, list).as_array().is_ok_and(|l| {
                !l.is_empty() && l.iter().all(|o| o.as_reference().is_ok_and(|id| self.hidden.contains(&id)))
            }),
            Err(_) => false,
        }
    }

    fn graphics_state(&self, object: Option<&Object>, now: &mut State) -> Result<()> {
        let Some(dict) = object.and_then(|o| resolve(self.doc, o).as_dict().ok()) else { return Ok(()) };
        for (key, opacity) in [(&b"ca"[..], &mut now.fill.opacity), (b"CA", &mut now.line.opacity)] {
            if let Some(value) = get(self.doc, dict, key).and_then(number) {
                *opacity = value as f32;
            }
        }
        if let Some(width) = get(self.doc, dict, b"LW").and_then(number) {
            now.line_width = width;
        }
        let blend = get(self.doc, dict, b"BM").map(|o| match o {
            Object::Array(list) => list.first().and_then(|o| o.as_name().ok()).unwrap_or(b"Normal"),
            o => o.as_name().unwrap_or(b"Normal"),
        });
        if blend.is_some_and(|b| b != b"Normal" && b != b"Compatible") {
            return Err(unsupported("a blend mode"));
        }
        if get(self.doc, dict, b"SMask").is_some_and(|m| m.as_dict().is_ok()) {
            return Err(unsupported("an opacity mask"));
        }
        Ok(())
    }

    fn colour(
        &self,
        paint: &mut Paint,
        operator: &str,
        name: &[u8],
        values: &[f64],
        resources: Option<&Dictionary>,
    ) -> Result<()> {
        match operator {
            "k" => paint.space = Space::Cmyk,
            "g" => paint.space = Space::Gray,
            "rg" => paint.space = Space::Rgb,
            "cs" => {
                paint.space = match name {
                    b"DeviceCMYK" => Space::Cmyk,
                    b"DeviceGray" => Space::Gray,
                    b"DeviceRGB" => Space::Rgb,
                    _ => resource(self.doc, resources, b"ColorSpace", name)
                        .map_or(Space::Other, |s| self.space(resolve(self.doc, s))),
                };
                paint.ink = Paint::new(paint.rgb).ink;
                return Ok(());
            }
            _ => {}
        }
        paint.set(values)
    }

    fn space(&self, object: &Object) -> Space {
        let find = || -> Option<Space> {
            let list = object.as_array().ok()?;
            let at = |i: usize| list.get(i).map(|o| resolve(self.doc, o));
            match at(0)?.as_name().ok()? {
                b"ICCBased" => {
                    match get(self.doc, &at(1)?.as_stream().ok()?.dict, b"N").and_then(number)? as i32 {
                        4 => Some(Space::Cmyk),
                        3 => Some(Space::Rgb),
                        1 => Some(Space::Gray),
                        _ => None,
                    }
                }
                b"CalRGB" => Some(Space::Rgb),
                b"Separation" if at(2)?.as_name().ok()? == b"DeviceCMYK" => {
                    let function = at(3)?.as_dict().ok()?;
                    let value = |key: &[u8]| get(self.doc, function, key).and_then(number);
                    let mix = |key: &[u8]| {
                        let v = numbers(self.doc, get(self.doc, function, key)?);
                        <[f64; 4]>::try_from(v).ok().map(|v| v.map(|v| v as f32))
                    };
                    if value(b"FunctionType")? != 2.0 || value(b"N")? != 1.0 {
                        return None;
                    }
                    Some(Space::Spot(mix(b"C0")?, mix(b"C1")?))
                }
                _ => None,
            }
        };
        find().unwrap_or(Space::Other)
    }

    // ---------------------------------------------------------------- shapes

    fn empty_mask(&self) -> Result<Mask> {
        Mask::new(self.sheet.width as u32, self.sheet.height as u32)
            .ok_or_else(|| "The page is too big".into())
    }

    fn clip(&self, now: &mut State, shape: &tiny_skia::Path, rule: FillRule) -> Result<()> {
        // The most common clip is the whole page, which changes nothing.
        let (w, h) = (self.sheet.width as f32, self.sheet.height as f32);
        let b = shape.bounds();
        let is_box = shape.points().len() <= 5
            && shape.points().iter().all(|p| {
                (p.x == b.left() || p.x == b.right()) && (p.y == b.top() || p.y == b.bottom())
            });
        if is_box && b.left() <= 0.5 && b.top() <= 0.5 && b.right() >= w - 0.5 && b.bottom() >= h - 0.5 {
            return Ok(());
        }
        let mut mask = self.empty_mask()?;
        mask.fill_path(shape, rule, true, tiny_skia::Transform::identity());
        if let Some(old) = &now.clip {
            mask.data_mut().par_iter_mut().zip(old.data()).for_each(|(a, &b)| {
                *a = (u16::from(*a) * u16::from(b) / 255) as u8;
            });
        }
        now.clip = Some(Arc::new(mask));
        Ok(())
    }

    fn fill(
        &mut self,
        shape: &tiny_skia::Path,
        rule: FillRule,
        paint: Paint,
        clip: &Option<Arc<Mask>>,
    ) -> Result<()> {
        self.was_rgb |= matches!(paint.space, Space::Rgb);
        let b = shape.bounds();
        let (w, h) = (self.sheet.width as f32, self.sheet.height as f32);
        let (left, top) = (b.left().floor().clamp(0.0, w), b.top().floor().clamp(0.0, h));
        let (right, bottom) = (b.right().ceil().clamp(0.0, w), b.bottom().ceil().clamp(0.0, h));
        if right <= left || bottom <= top {
            return Ok(());
        }
        // Only the part of the sheet that the shape covers.
        let (wide, high) = ((right - left) as usize, (bottom - top) as usize);
        let mut cover = Mask::new(wide as u32, high as u32).ok_or("The page is too big")?;
        cover.fill_path(shape, rule, true, tiny_skia::Transform::from_translate(-left, -top));

        let max = MARK_MAX_POINTS * (self.dpi / 72.0) as f32;
        let [c, m, y, k] = paint.ink;
        let is_mark = b.width() <= max && b.height() <= max && k > 250.0 && c.min(m).min(y) > 100.0;
        self.shapes |= !is_mark;

        for row in 0..high {
            let at = (top as usize + row) * self.sheet.width + left as usize;
            for x in 0..wide {
                let mut opacity = f32::from(cover.data()[row * wide + x]) / 255.0 * paint.opacity;
                if let Some(clip) = clip {
                    opacity *= f32::from(clip.data()[at + x]) / 255.0;
                }
                if opacity <= 0.0 {
                    continue;
                }
                if is_mark {
                    let [c, m, y, k] = paint.ink.map(|v| (v + 0.5) as u8);
                    let mark: Pixel = [c, m, y, k, (opacity * 255.0 + 0.5) as u8];
                    self.sheet.marks.push((at + x, mark));
                } else {
                    paint_over(&mut self.sheet.pixels[at + x], paint.ink, opacity);
                }
            }
        }
        Ok(())
    }

    fn stroke(&mut self, shape: &tiny_skia::Path, now: &State) -> Result<()> {
        let width = (now.line_width * now.matrix.scale()).max(1.0) as f32;
        match shape.stroke(&Stroke { width, ..Stroke::default() }, 1.0) {
            Some(outline) => self.fill(&outline, FillRule::Winding, now.line, &now.clip),
            None => Ok(()),
        }
    }

    fn text(&mut self, parts: &[Object], now: &mut State, visible: bool) -> Result<()> {
        let font = now.text.font.clone().ok_or("Can't read this PDF (text without a font)")?;
        if now.text.mode != 0 && now.text.mode != 3 {
            return Err(unsupported("outlined text"));
        }
        for part in parts {
            if let Some(shift) = number(part) {
                let x = -shift / 1000.0 * now.text.size * now.text.stretch;
                now.text.matrix = Matrix([1.0, 0.0, 0.0, 1.0, x, 0.0]).then(now.text.matrix);
                continue;
            }
            let Ok(codes) = part.as_str() else { continue };
            for &code in codes {
                let t = &now.text;
                let place = Matrix([t.size * t.stretch, 0.0, 0.0, t.size, 0.0, t.rise])
                    .then(t.matrix)
                    .then(now.matrix);
                if visible
                    && t.mode == 0
                    && let Some(shape) = font.outline(code, place)?
                {
                    self.fill(&shape, FillRule::Winding, now.fill, &now.clip)?;
                }
                let t = &mut now.text;
                let space = if code == b' ' { t.word_space } else { 0.0 };
                let x = (font.width(code) * t.size + t.char_space + space) * t.stretch;
                t.matrix = Matrix([1.0, 0.0, 0.0, 1.0, x, 0.0]).then(t.matrix);
            }
        }
        Ok(())
    }

    // -------------------------------------------------------------- pictures

    fn object(&mut self, object: &'a Object, parent: Option<&'a Dictionary>, now: &State) -> Result<()> {
        let stream = resolve(self.doc, object).as_stream().map_err(bad)?;
        if stream.dict.get(b"OC").is_ok_and(|layer| self.is_hidden(layer)) {
            return Ok(());
        }
        match get(self.doc, &stream.dict, b"Subtype").and_then(|o| o.as_name().ok()) {
            Some(b"Image") => {
                let mut picture = load_picture(self.doc, stream, self.sheet.rgb)?;
                self.was_rgb |= picture.was_rgb;
                if self.sheet.rgb && self.sheet.profile.is_none() {
                    self.sheet.profile = picture.profile.take();
                }
                self.picture(&picture, now);
                Ok(())
            }
            Some(b"Form") => {
                if self.depth > 20 {
                    return Err("Can't read this PDF (too many nested groups)".into());
                }
                if now.fill.opacity < 1.0 && stream.dict.has(b"Group") {
                    return Err(unsupported("a see-through group"));
                }
                let mut inner = now.clone();
                let matrix = get(self.doc, &stream.dict, b"Matrix").map(|m| numbers(self.doc, m));
                if let Some(Ok(matrix)) = matrix.map(<[f64; 6]>::try_from) {
                    inner.matrix = Matrix(matrix).then(inner.matrix);
                }
                let edges = get(self.doc, &stream.dict, b"BBox").map(|b| numbers(self.doc, b));
                if let Some(Ok(edges)) = edges.map(<[f64; 4]>::try_from) {
                    let mut path = PathBuilder::new();
                    add_box(&mut path, inner.matrix, edges);
                    if let Some(path) = path.finish() {
                        self.clip(&mut inner, &path, FillRule::Winding)?;
                    }
                }
                let resources =
                    get(self.doc, &stream.dict, b"Resources").and_then(|r| r.as_dict().ok()).or(parent);
                let bytes = stream.get_plain_content().map_err(bad)?;
                self.depth += 1;
                let result = self.run(&bytes, resources, inner);
                self.depth -= 1;
                result
            }
            _ => Err(unsupported("an unknown kind of object")),
        }
    }

    fn picture(&mut self, picture: &Picture, now: &State) {
        let [a, b, c, d, ..] = now.matrix.0;
        let (wide, covers) = (a.hypot(b), a.hypot(b) * c.hypot(d));
        if wide > 0.0 && self.largest.is_none_or(|(most, _)| covers > most) {
            self.largest = Some((covers, picture.width as f64 / wide * self.dpi));
        }
        // From picture pixels (counted from the top left) to sheet pixels.
        let (pw, ph) = (picture.width as f64, picture.height as f64);
        let place = Matrix([1.0 / pw, 0.0, 0.0, -1.0 / ph, 0.0, 1.0]).then(now.matrix);
        let Some(back) = place.inverse() else { return };
        let corners = [(0.0, 0.0), (pw, 0.0), (0.0, ph), (pw, ph)].map(|(x, y)| place.apply(x, y));
        let range = |v: [f64; 4], max: usize| {
            let low = v.iter().copied().fold(f64::MAX, f64::min).floor() - 1.0;
            let high = v.iter().copied().fold(f64::MIN, f64::max).ceil() + 1.0;
            (low.clamp(0.0, max as f64) as usize, high.clamp(0.0, max as f64) as usize)
        };
        let (left, right) = range(corners.map(|c| c.0), self.sheet.width);
        let (top, bottom) = range(corners.map(|c| c.1), self.sheet.height);
        let [a, b, c, d, ..] = back.0;
        // Picture pixels per sheet pixel, so that shrinking uses all of them.
        let (spread_x, spread_y) = ((a.abs() + c.abs()).max(1.0), (b.abs() + d.abs()).max(1.0));

        let width = self.sheet.width;
        let rows = &mut self.sheet.pixels[top * width..bottom * width];
        rows.par_chunks_mut(width).enumerate().for_each(|(row, pixels)| {
            let y = top + row;
            let (mut across, mut down) = (Weights::default(), Weights::default());
            for x in left..right {
                let clip = now.clip.as_ref().map_or(255, |m| m.data()[y * width + x]);
                if clip == 0 {
                    continue;
                }
                let (u, v) = back.apply(x as f64 + 0.5, y as f64 + 0.5);
                across.place(u, spread_x, picture.width);
                down.place(v, spread_y, picture.height);
                let Some((ink, opacity)) = picture.sample(&across, &down) else { continue };
                let opacity = opacity * f32::from(clip) / 255.0 * now.fill.opacity;
                paint_over(&mut pixels[x], ink, opacity);
            }
        });
    }
}

fn add_box(path: &mut PathBuilder, matrix: Matrix, [a, b, c, d]: [f64; 4]) {
    for (i, (x, y)) in [(a, b), (c, b), (c, d), (a, d)].into_iter().enumerate() {
        let (x, y) = matrix.apply(x, y);
        if i == 0 {
            path.move_to(x as f32, y as f32);
        } else {
            path.line_to(x as f32, y as f32);
        }
    }
    path.close();
}

/// Which picture pixels along one axis make up a sheet pixel, and how much of each.
#[derive(Default)]
pub struct Weights {
    pub first: usize,
    pub amounts: Vec<f32>,
    last: Option<f64>,
}

impl Weights {
    fn place(&mut self, centre: f64, spread: f64, size: usize) {
        if self.last == Some(centre) {
            return;
        }
        self.last = Some(centre);
        self.amounts.clear();
        // Pixels that line up (nearly) exactly are copied, not resampled.
        let nearest = (centre - 0.5).round();
        if spread < 1.0001 && (centre - 0.5 - nearest).abs() < 0.02 {
            if nearest >= 0.0 && (nearest as usize) < size {
                self.first = nearest as usize;
                self.amounts.push(1.0);
            }
            return;
        }
        let mut i = (centre - 2.0 * spread - 0.5).ceil();
        let to = (centre + 2.0 * spread - 0.5).floor();
        let mut total = 0.0;
        while i <= to {
            let weight = cubic(((i + 0.5 - centre) / spread).abs());
            total += weight;
            if i >= 0.0 && (i as usize) < size {
                if self.amounts.is_empty() {
                    self.first = i as usize;
                }
                self.amounts.push(weight as f32);
            }
            i += 1.0;
        }
        for weight in &mut self.amounts {
            *weight /= total as f32;
        }
    }
}

/// Catmull-Rom, the usual "bicubic".
fn cubic(x: f64) -> f64 {
    match x {
        ..1.0 => 1.5 * x * x * x - 2.5 * x * x + 1.0,
        1.0..2.0 => -0.5 * x * x * x + 2.5 * x * x - 4.0 * x + 2.0,
        _ => 0.0,
    }
}
