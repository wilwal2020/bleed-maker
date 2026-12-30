//! Turns the artwork PDF (from Illustrator, or saved by Photoshop) into a sheet
//! of pixels, keeping the ink values exactly as they are in the file.
//!
//! Anything this can't draw correctly is refused with a message instead of
//! being left out of the print without anyone noticing.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    ops::Range,
    path::Path,
    sync::{
        Arc,
        mpsc::{Receiver, TryRecvError, channel},
    },
    time::Duration,
};

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, content::Content};
use rayon::{Scope, Yield, prelude::*};
use tiny_skia::{FillRule, Mask, PathBuilder, Stroke};

use crate::{
    edit::{self, Edits},
    font::Font,
    image::{Picture, grey_ink, load_picture},
    pdf,
    shade::Shade,
    sheet::{Blend, DPI, Pixel, Sheet, blend_over, paint_over},
    space::{Base, ColourSpace},
    vector::ink_from_rgb,
};

/// Registration marks: small shapes in the rich black of the sheet template.
const MARK_MAX_POINTS: f32 = 36.0;

/// Shapes with more pixels around them than this are painted by several threads.
const LARGE_SHAPE: usize = 1 << 15;

pub type Result<T> = std::result::Result<T, String>;

/// Why something can't go on an RGB sheet.
pub const HAS_INKS: &str = "It has inks";

/// Whether the spot colour PMS 100 is painted white, as the settings say.
static PMS_100_WHITE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_pms_100_white(on: bool) {
    PMS_100_WHITE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether a spot colour of this name is painted white: PMS 100, if that was chosen, as
/// PANTONE 100 C, Pantone 100 U, PMS 100 and the like.
fn is_white_spot(name: &[u8]) -> bool {
    PMS_100_WHITE.load(std::sync::atomic::Ordering::Relaxed) && is_pms_100(name)
}

fn is_pms_100(name: &[u8]) -> bool {
    let name = String::from_utf8_lossy(name).replace("#20", " ").to_uppercase();
    let words: Vec<&str> = name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect();
    match words.as_slice() {
        [brand, "100", after @ ..] if matches!(*brand, "PANTONE" | "PMS") => {
            after.len() <= 1 && after.iter().all(|end| matches!(*end, "C" | "U" | "M" | "CP" | "UP" | "CV" | "CVC" | "CVU"))
        }
        _ => false,
    }
}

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
    /// What it was made of. Where each one is only if that was asked for.
    pub parts: Option<Parts>,
    /// It has registration marks, also if they are left out.
    pub found_marks: bool,
    /// The colours of its shapes.
    pub colours: edit::Colours,
}

/// Everything that was painted on a page, the lowest first.
#[derive(Default)]
pub struct Parts {
    pub list: Vec<Part>,
    /// The topmost one at every pixel, or `NO_PART`.
    pub at: Vec<u32>,
}

pub const NO_PART: u32 = u32::MAX;

/// One shape, piece of text or picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    pub number: usize,
    pub is_picture: bool,
    /// Left, top, right and bottom of what it covers, in pixels.
    pub area: [usize; 4],
    /// How many pixels it covers.
    pub covers: usize,
    /// The inks and opacity, for a shape that is only filled with one colour.
    pub colour: Option<[u8; 5]>,
}

impl Parts {
    /// The parts at the bottom that fill the whole page, or everything that is on it, as
    /// long as there is something else on top of those. Then the shapes further up that
    /// have exactly the same colour, as those are often put inside artwork to look like the
    /// background shows there. Not when that is white, which is a colour of its own.
    pub fn background(&self, size: [usize; 2]) -> (Vec<usize>, Vec<usize>) {
        let all = self.list.iter().filter(|part| part.covers > 0);
        let Some(around) = all.clone().map(|part| part.area).reduce(join) else { return (Vec::new(), Vec::new()) };
        let fills = |part: &&Part| {
            let [left, top, right, bottom] = part.area;
            let room = [around, [0, 0, size[0], size[1]]].map(|[a, b, c, d]| ((c - a), (d - b)));
            let fits = room.iter().any(|&(wide, high)| (right - left) * 100 >= wide * 95 && (bottom - top) * 100 >= high * 95);
            fits && part.covers * 100 >= (right - left) * (bottom - top) * 90
        };
        let bottom: Vec<&Part> = all.clone().take_while(fills).collect();
        if bottom.len() == all.clone().count() {
            return (Vec::new(), Vec::new());
        }
        let is_ink = |colour: &[u8; 5]| colour[..4].iter().any(|&ink| ink > 0);
        let colours: Vec<[u8; 5]> = bottom.iter().filter_map(|part| part.colour).filter(is_ink).collect();
        let alike = all.skip(bottom.len()).filter(|part| part.colour.is_some_and(|colour| colours.contains(&colour)));
        let alike = alike.map(|part| part.number).collect();
        (bottom.into_iter().map(|part| part.number).collect(), alike)
    }
}

fn join(a: [usize; 4], b: [usize; 4]) -> [usize; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// The same with another number of pixels per inch. Marks in a flat picture are only
/// set apart at the usual number.
pub fn draw_sheet(file: &Path, keep_rgb: bool, dpi: f64) -> Result<Drawn> {
    let edits = edit::of(file);
    let doc = pdf::open(file)?;
    let mut drawn = draw_page(&doc, None, keep_rgb, dpi, &edits, false)?;
    edit::found_marks(file, drawn.found_marks);
    edit::found_colours(file, drawn.colours.clone());
    if edits.hidden.is_empty()
        && edits.holes.is_empty()
        && let Some(parts) = &drawn.parts
    {
        edit::found_background(file, parts.background([drawn.sheet.width, drawn.sheet.height]));
    }
    let judge = judge(&doc, None, keep_rgb, dpi, &edits);
    cut_sheet_by(&mut drawn.sheet, judge.as_ref(), &edits, dpi / DPI);
    Ok(drawn)
}

/// The page with its own colours, to tell its background by, if colours were changed into
/// others and the background was clicked: a logo made white is no background, also when
/// that is white.
pub fn judge(doc: &Document, page: Option<u32>, keep_rgb: bool, dpi: f64, edits: &Edits) -> Option<Sheet> {
    if edits.recolour.is_empty() && !edits.white || edits.cut.points.is_empty() {
        return None;
    }
    let own = Edits { recolour: Vec::new(), white: false, ..edits.clone() };
    draw_page(doc, page, keep_rgb, dpi, &own, false).ok().map(|drawn| drawn.sheet)
}

/// Makes the background of a sheet see-through, if it was clicked.
pub fn cut_sheet(sheet: &mut Sheet, edits: &Edits, scale: f64) {
    cut_sheet_by(sheet, None, edits, scale);
}

/// Changes the colours of what is shown as the colour edits want, pixel by pixel, for a
/// sheet that was drawn without them. Marks are kept apart, so they stay as they are.
pub fn colour_pixels(sheet: &mut Sheet, edits: &Edits) {
    if edits.recolour.is_empty() && !edits.white {
        return;
    }
    for pixel in sheet.pixels.iter_mut().filter(|pixel| pixel[4] > 0) {
        let ink = [pixel[0], pixel[1], pixel[2], pixel[3]].map(f32::from);
        let new = if edits.white { Some([0.0; 4]) } else { edit::recoloured(&edits.recolour, ink) };
        if let Some(new) = new {
            for (at, value) in new.into_iter().enumerate() {
                pixel[at] = value.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// The same, telling the background by the colours of `judge` if there is one.
pub fn cut_sheet_by(sheet: &mut Sheet, judge: Option<&Sheet>, edits: &Edits, scale: f64) {
    if let Some(gone) = edit::erased(sheet.width, sheet.height, &edits.erased) {
        sheet.pixels.par_iter_mut().zip(gone).filter(|(_, gone)| *gone).for_each(|(pixel, _)| *pixel = [0; 5]);
    }
    if edits.cut.points.is_empty() {
        return;
    }
    let mut colours: Vec<[u8; 4]> = sheet.pixels.par_iter().map(|&[c, m, y, k, _]| [c, m, y, k]).collect();
    let mut opacity: Vec<u8> = sheet.pixels.par_iter().map(|pixel| pixel[4]).collect();
    let judge: Option<Vec<[u8; 4]>> = judge.map(|judge| judge.pixels.par_iter().map(|&[c, m, y, k, _]| [c, m, y, k]).collect());
    edit::cut(sheet.width, &mut colours, judge.as_deref(), &mut opacity, |ink| sheet.seen(ink), &edits.cut, scale as f32);
    let new = colours.into_par_iter().zip(opacity);
    sheet.pixels.par_iter_mut().zip(new).for_each(|(pixel, ([c, m, y, k], opacity))| {
        *pixel = if opacity > 0 { [c, m, y, k, opacity] } else { [0; 5] };
    });
}

/// Draws a page, counted from 1, or the only one there is.
pub fn draw_page<'a>(doc: &'a Document, number_of_page: Option<u32>, keep_rgb: bool, dpi: f64, edits: &Edits, with_parts: bool) -> Result<Drawn> {
    let pages = doc.get_pages();
    let page_id = match number_of_page {
        Some(number) => *pages.get(&number).ok_or("This PDF doesn't have that page")?,
        None if pages.len() > 1 => return Err(format!("This PDF has {} pages, it should have one", pages.len())),
        None => *pages.values().next().ok_or("This PDF has no pages")?,
    };
    let page = doc.get_dictionary(page_id).map_err(bad)?;
    if inherited(doc, page, b"Rotate").and_then(number).is_some_and(|r| r % 360.0 != 0.0) {
        return Err(unsupported("a rotated page"));
    }
    let edges = inherited(doc, page, b"MediaBox").map(|o| numbers(doc, o)).unwrap_or_default();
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

    let resources = inherited(doc, page, b"Resources").and_then(|r| r.as_dict().ok());
    let bytes = doc.get_page_content(page_id);
    let matrix = Matrix([scale, 0.0, 0.0, -scale, -left * scale, top * scale]);
    // Also tells whether there was anything with red, green and blue.
    let draw_with = |rgb: bool, meanwhile: &Scope<'a>| -> Result<(Drawn, Vec<(usize, Pixel)>, bool)> {
        let mut sheet = Sheet::new(width, height);
        (sheet.rgb, sheet.profile) = (rgb, resources.and_then(|r| profile(doc, r, rgb)));
        // Without where each one is, unless that is asked for, as that takes a lot of memory.
        let at = if with_parts { vec![NO_PART; width * height] } else { Vec::new() };
        let parts = Some(Parts { list: Vec::new(), at });
        let left_out = edits.hidden.iter().chain(&edits.holes).copied().collect();
        let mut painter = Painter {
            doc,
            hidden: hidden_layers(doc),
            sheet,
            depth: 0,
            was_rgb: false,
            dpi,
            shapes: false,
            largest: None,
            count: 0,
            left_out,
            holes: edits.holes.iter().copied().collect(),
            is_hole: false,
            parts,
            coming: VecDeque::new(),
            meanwhile,
            spaces: Vec::new(),
            known_spaces: HashMap::new(),
            shades: Vec::new(),
            known_shades: HashMap::new(),
            recolour: edits.recolour.clone(),
            white: edits.white,
            is_apart: false,
            apart: Vec::new(),
            tally: HashMap::new(),
        };
        painter.find_pictures(&bytes, resources, 0);
        let (fill, line) = (Paint::new(rgb), Paint::new(rgb));
        let state = State { matrix, clip: None, unmasked: None, fill, line, line_width: 1.0, text: TextState::default() };
        painter.run(&bytes, resources, state)?;
        let picture_dpi = painter.largest.map(|(_, dpi)| dpi);
        let mut colours: Vec<([u8; 4], usize)> = painter.tally.into_iter().filter(|(_, count)| *count > 0).collect();
        colours.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let colours = edit::Colours { all: colours, rgb: painter.sheet.rgb };
        let drawn = Drawn { sheet: painter.sheet, shapes: painter.shapes, picture_dpi, parts: painter.parts, found_marks: false, colours };
        Ok((drawn, painter.apart, painter.was_rgb))
    };
    let draw = |rgb: bool| rayon::in_place_scope(|meanwhile| draw_with(rgb, meanwhile));
    if keep_rgb {
        match draw(true) {
            Ok((mut drawn, apart, true)) => {
                drawn.found_marks = !drawn.sheet.marks.is_empty();
                if edits.no_marks {
                    drawn.sheet.marks.clear();
                }
                drawn.sheet.marks.extend(apart);
                return Ok(drawn);
            }
            Err(why) if why != HAS_INKS => return Err(why),
            _ => {}
        }
    }
    let (mut drawn, apart, _) = draw(false)?;
    if drawn.sheet.marks.is_empty() && dpi == DPI {
        crate::marks::set_apart(&mut drawn.sheet);
    }
    drawn.found_marks = !drawn.sheet.marks.is_empty();
    if edits.no_marks {
        drawn.sheet.marks.clear();
    }
    drawn.sheet.marks.extend(apart);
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

pub fn inherited<'a>(doc: &'a Document, page: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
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

pub fn hidden_layers(doc: &Document) -> HashSet<ObjectId> {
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
    /// One of the others, kept by the painter, and what it ends up as.
    Custom(usize, Base),
    /// Gradients.
    Pattern,
    Other,
}

#[derive(Clone, Copy)]
struct Paint {
    space: Space,
    ink: [f32; 4],
    opacity: f32,
    /// For an RGB sheet.
    rgb: bool,
    blend: Blend,
    /// A gradient kept by the painter, painted instead of the ink.
    shade: Option<usize>,
}

impl Paint {
    fn new(rgb: bool) -> Self {
        Self { space: Space::Gray, ink: grey_ink(0, rgb).map(f32::from), opacity: 1.0, rgb, blend: Blend::Normal, shade: None }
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

/// The ink of grey, red, green and blue, or CMYK values from 0 to 1.
fn plain_ink(base: Base, values: [f64; 4], rgb: bool) -> Result<[f32; 4]> {
    let mut paint = Paint::new(rgb);
    paint.space = match base {
        Base::Gray => Space::Gray,
        Base::Rgb => Space::Rgb,
        Base::Cmyk => Space::Cmyk,
    };
    paint.set(&values[..base.channels()])?;
    Ok(paint.ink)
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
    /// The clip as it was before an opacity mask was added to it, while there is one.
    unmasked: Option<Option<Arc<Mask>>>,
    fill: Paint,
    line: Paint,
    line_width: f64,
    text: TextState,
}

struct Painter<'a, 's> {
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
    /// How many parts there were until now, and the numbers of those that are left out.
    count: usize,
    left_out: HashSet<usize>,
    /// Those that take away what is under them, and whether the last part is one.
    holes: HashSet<usize>,
    is_hole: bool,
    parts: Option<Parts>,
    /// The pictures that are still to come, the next one first. The first few of them are
    /// being unpacked already, and arrive here.
    coming: VecDeque<(&'a Stream, Option<Receiver<Result<Picture>>>)>,
    /// For work to do meanwhile.
    meanwhile: &'s Scope<'a>,
    /// Kinds of colour and gradients that were used, and where they are in the file.
    spaces: Vec<ColourSpace>,
    known_spaces: HashMap<usize, Space>,
    shades: Vec<Shade>,
    known_shades: HashMap<(usize, [u64; 6]), usize>,
    /// Colours that are changed into others.
    recolour: Vec<([u8; 4], [u8; 4])>,
    /// Everything but the marks is painted white.
    white: bool,
    /// What is painted now gets no bleed, and what that was so far. Kept apart like marks, but
    /// it stays when those are left out.
    is_apart: bool,
    apart: Vec<(usize, Pixel)>,
    /// How many pixels each colour of a shape covers, as it was in the file.
    tally: HashMap<[u8; 4], usize>,
}

/// How many pixels of pictures are unpacked ahead at most.
const AHEAD: usize = 40_000_000;

impl<'a> Painter<'a, '_> {
    /// Finds all pictures in the order in which they are painted.
    fn find_pictures(&mut self, bytes: &[u8], resources: Option<&'a Dictionary>, depth: usize) {
        let Ok(content) = Content::decode(bytes) else { return };
        let mut sections: Vec<bool> = Vec::new();
        for op in &content.operations {
            let name = |i: usize| op.operands.get(i).and_then(|o| o.as_name().ok()).unwrap_or_default();
            match op.operator.as_str() {
                "BDC" => {
                    let layer = resource(self.doc, resources, b"Properties", name(1)).filter(|_| name(0) == b"OC");
                    sections.push(layer.is_some_and(|layer| self.is_hidden(layer)));
                }
                "BMC" => sections.push(false),
                "EMC" => drop(sections.pop()),
                "Do" if !sections.contains(&true) => {
                    let found = resource(self.doc, resources, b"XObject", name(0)).and_then(|o| resolve(self.doc, o).as_stream().ok());
                    let Some(stream) = found.filter(|s| !s.dict.get(b"OC").is_ok_and(|layer| self.is_hidden(layer))) else { continue };
                    match get(self.doc, &stream.dict, b"Subtype").and_then(|o| o.as_name().ok()) {
                        Some(b"Image") => self.coming.push_back((stream, None)),
                        Some(b"Form") if depth < 20 => {
                            let own = get(self.doc, &stream.dict, b"Resources").and_then(|r| r.as_dict().ok());
                            if let Ok(bytes) = stream.get_plain_content() {
                                self.find_pictures(&bytes, own.or(resources), depth + 1);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    /// Unpacks a picture, and starts with the next ones, which then happens while this one is
    /// being painted.
    fn unpack(&mut self, stream: &'a Stream) -> Result<Picture> {
        let (doc, rgb) = (self.doc, self.sheet.rgb);
        let Some(at) = self.coming.iter().position(|(other, _)| std::ptr::eq(*other, stream)) else {
            return load_picture(doc, stream, rgb);
        };
        self.coming.drain(..at);
        let mut room = AHEAD;
        for (i, (next, arrives)) in self.coming.iter_mut().enumerate() {
            let size = [&b"Width"[..], b"Height"].map(|key| get(doc, &next.dict, key).and_then(number).unwrap_or(0.0) as usize);
            let pixels = size[0].saturating_mul(size[1]);
            if i > 0 && pixels > room {
                break;
            }
            room = room.saturating_sub(pixels);
            if arrives.is_none() {
                let (send, receive) = channel();
                let next: &'a Stream = next;
                self.meanwhile.spawn(move |_| drop(send.send(load_picture(doc, next, rgb))));
                *arrives = Some(receive);
            }
        }
        let arrives = self.coming.pop_front().and_then(|(_, arrives)| arrives).ok_or("Can't read a picture in this PDF")?;
        loop {
            // This thread may be one of those that unpack.
            match arrives.try_recv() {
                Ok(picture) => return picture,
                Err(TryRecvError::Empty) => match rayon::yield_now() {
                    Some(Yield::Executed) => {}
                    Some(Yield::Idle) => std::thread::sleep(Duration::from_micros(200)),
                    None => return arrives.recv().map_err(|_| "Can't read a picture in this PDF")?,
                },
                Err(TryRecvError::Disconnected) => return Err("Can't read a picture in this PDF".into()),
            }
        }
    }

    /// Counts the next part. Tells whether to paint it.
    fn next_part(&mut self, is_picture: bool) -> bool {
        let number = self.count;
        self.count += 1;
        let on = !self.left_out.contains(&number);
        self.is_hole = self.holes.contains(&number);
        if let Some(parts) = self.parts.as_mut().filter(|_| on) {
            parts.list.push(Part { number, is_picture, area: [usize::MAX, usize::MAX, 0, 0], covers: 0, colour: None });
        }
        on
    }

    fn run(&mut self, bytes: &[u8], resources: Option<&'a Dictionary>, mut now: State) -> Result<()> {
        let content = Content::decode(bytes).map_err(bad)?;
        // Patterns are placed from where this starts.
        let base = now.matrix;
        let mut saved: Vec<State> = Vec::new();
        let mut path = PathBuilder::new();
        let mut here = (0.0, 0.0);
        let mut new_clip: Option<FillRule> = None;
        // One entry per open marked section, true if it hides its contents.
        let mut sections: Vec<bool> = Vec::new();
        // Which of them hold something that gets no bleed.
        let mut labels: Vec<bool> = Vec::new();

        for op in &content.operations {
            self.is_apart = labels.contains(&true);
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
                    self.graphics_state(resource(self.doc, resources, b"ExtGState", name(0)), resources, &mut now)?;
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
                    let counted = visible && what != "n";
                    let visible = counted && self.next_part(false);
                    if counted && !visible && self.is_hole && matches!(what, "f" | "F" | "f*") {
                        self.paint_shape(&shape, rule, now.fill, &now.clip, true)?;
                    }
                    if visible && matches!(what, "f" | "F" | "f*" | "B" | "B*" | "b" | "b*") {
                        self.fill(&shape, rule, now.fill, &now.clip)?;
                    }
                    if visible
                        && matches!(what, "f" | "F" | "f*")
                        && let Some(part) = self.parts.as_mut().and_then(|parts| parts.list.last_mut())
                    {
                        let [c, m, y, k] = now.fill.ink.map(|ink| (ink + 0.5).clamp(0.0, 255.0) as u8);
                        part.colour = Some([c, m, y, k, (now.fill.opacity * 255.0 + 0.5).clamp(0.0, 255.0) as u8]);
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
                    self.colour(&mut now.fill, &op.operator, name(0), &values(), resources, base)?;
                }
                "K" | "G" | "RG" | "CS" | "SC" | "SCN" => {
                    self.colour(&mut now.line, &op.operator.to_lowercase(), name(0), &values(), resources, base)?;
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
                    let visible = visible && self.next_part(false);
                    self.text(parts, &mut now, visible)?;
                }

                // Layers.
                "BMC" => {
                    sections.push(false);
                    labels.push(name(0) == crate::large::NO_BLEED);
                }
                "BDC" => {
                    labels.push(false);
                    let layer = (name(0) == b"OC")
                        .then(|| resource(self.doc, resources, b"Properties", name(1)))
                        .flatten();
                    sections.push(layer.is_some_and(|l| self.is_hidden(l)));
                }
                "EMC" => {
                    sections.pop();
                    labels.pop();
                }

                "Do" if visible => {
                    let object = resource(self.doc, resources, b"XObject", name(0))
                        .ok_or("Can't read this PDF (missing picture)")?;
                    self.object(object, resources, &now)?;
                }
                "sh" if visible => {
                    let on = self.next_part(false);
                    if on || self.is_hole {
                        let object = resource(self.doc, resources, b"Shading", name(0)).ok_or("Can't read this PDF (missing gradient)")?;
                        let shade = self.shade_of(object, now.matrix)?;
                        let mut path = PathBuilder::new();
                        match self.shades[shade].bounds {
                            Some(bounds) => add_box(&mut path, now.matrix, bounds),
                            None => add_box(&mut path, IDENTITY, [0.0, 0.0, self.sheet.width as f64, self.sheet.height as f64]),
                        }
                        let paint = Paint { shade: Some(shade), ..now.fill };
                        if let Some(shape) = path.finish() {
                            self.paint_shape(&shape, FillRule::Winding, paint, &now.clip, !on)?;
                        }
                    }
                }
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

    fn graphics_state(&mut self, object: Option<&'a Object>, resources: Option<&'a Dictionary>, now: &mut State) -> Result<()> {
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
        if let Some(blend) = blend {
            let blend = Blend::from_name(blend).ok_or_else(|| unsupported("a blend mode"))?;
            (now.fill.blend, now.line.blend) = (blend, blend);
        }
        match get(self.doc, dict, b"SMask") {
            Some(Object::Dictionary(mask)) => {
                let mask = self.opacity_mask(mask, resources, now)?;
                let before = now.unmasked.take().unwrap_or_else(|| now.clip.clone());
                let mut clip = mask;
                if let Some(old) = &before {
                    clip.data_mut().par_iter_mut().zip(old.data()).for_each(|(a, &b)| {
                        *a = (u16::from(*a) * u16::from(b) / 255) as u8;
                    });
                }
                now.clip = Some(Arc::new(clip));
                now.unmasked = Some(before);
            }
            Some(Object::Name(none)) if none == b"None" => {
                if let Some(before) = now.unmasked.take() {
                    now.clip = before;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// How much of what comes next shows: the lightness or the opacity of a group that is
    /// drawn by itself for that.
    fn opacity_mask(&mut self, mask: &'a Dictionary, resources: Option<&'a Dictionary>, now: &State) -> Result<Mask> {
        let doc = self.doc;
        let by_alpha = get(doc, mask, b"S").and_then(|o| o.as_name().ok()) == Some(b"Alpha");
        if get(doc, mask, b"TR").is_some_and(|t| t.as_name().is_err()) {
            return Err(unsupported("an opacity mask with adjusted levels"));
        }
        let group = mask.get(b"G").map_err(|_| unsupported("an opacity mask without contents"))?;
        // What shows where the group has nothing.
        let behind = match get(doc, mask, b"BC").map(|b| numbers(doc, b)).unwrap_or_default()[..] {
            _ if by_alpha => 0.0,
            [gray] => gray,
            [r, g, b] => 0.3 * r + 0.59 * g + 0.11 * b,
            [c, m, y, k] => 0.3 * (1.0 - c) * (1.0 - k) + 0.59 * (1.0 - m) * (1.0 - k) + 0.11 * (1.0 - y) * (1.0 - k),
            _ => 0.0,
        } as f32;

        // The group is drawn on an empty sheet, and counts as no part of the page.
        let size = self.sheet.pixels.len();
        let pixels = std::mem::replace(&mut self.sheet.pixels, vec![[0; 5]; size]);
        let marks = std::mem::take(&mut self.sheet.marks);
        let parts = self.parts.take();
        let tally = std::mem::take(&mut self.tally);
        let left_out = std::mem::take(&mut self.left_out);
        let holes = std::mem::take(&mut self.holes);
        let recolour = std::mem::take(&mut self.recolour);
        let white = std::mem::replace(&mut self.white, false);
        let (count, is_hole, shapes, largest, was_rgb) = (self.count, self.is_hole, self.shapes, self.largest, self.was_rgb);
        let mut inner = now.clone();
        (inner.clip, inner.unmasked) = (None, None);
        (inner.fill.opacity, inner.line.opacity) = (1.0, 1.0);
        (inner.fill.blend, inner.line.blend) = (Blend::Normal, Blend::Normal);
        let drawn = self.object(group, resources, &inner);
        let layer = std::mem::replace(&mut self.sheet.pixels, pixels);
        self.sheet.marks = marks;
        (self.parts, self.tally, self.left_out, self.holes, self.recolour, self.white) = (parts, tally, left_out, holes, recolour, white);
        (self.count, self.is_hole, self.shapes, self.largest, self.was_rgb) = (count, is_hole, shapes, largest, was_rgb);
        drawn?;

        let mut mask = self.empty_mask()?;
        mask.data_mut().par_iter_mut().zip(&layer).for_each(|(shown, &[c, m, y, k, a])| {
            let opacity = f32::from(a) / 255.0;
            let value = if by_alpha {
                opacity
            } else {
                let [c, m, y, k] = [c, m, y, k].map(|v| 1.0 - f32::from(v) / 255.0);
                let light = 0.3 * c * k + 0.59 * m * k + 0.11 * y * k;
                light * opacity + behind * (1.0 - opacity)
            };
            *shown = (value * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        });
        Ok(mask)
    }

    #[allow(clippy::too_many_arguments)]
    fn colour(
        &mut self,
        paint: &mut Paint,
        operator: &str,
        name: &[u8],
        values: &[f64],
        resources: Option<&'a Dictionary>,
        base: Matrix,
    ) -> Result<()> {
        let doc = self.doc;
        match operator {
            "k" => paint.space = Space::Cmyk,
            "g" => paint.space = Space::Gray,
            "rg" => paint.space = Space::Rgb,
            "cs" => {
                paint.space = match name {
                    b"DeviceCMYK" => Space::Cmyk,
                    b"DeviceGray" => Space::Gray,
                    b"DeviceRGB" => Space::Rgb,
                    b"Pattern" => Space::Pattern,
                    _ => resource(doc, resources, b"ColorSpace", name).map_or(Space::Other, |s| self.space(resolve(doc, s))),
                };
                (paint.ink, paint.shade) = (Paint::new(paint.rgb).ink, None);
                return Ok(());
            }
            _ => {}
        }
        paint.shade = None;
        match paint.space {
            Space::Custom(at, base) => {
                if self.spaces[at].is_nothing() {
                    // An ink that isn't printed. Nothing is left of what is painted with it.
                    paint.opacity = 0.0;
                }
                paint.ink = plain_ink(base, self.spaces[at].to_base(values), paint.rgb)?;
                Ok(())
            }
            Space::Pattern => {
                let pattern = resource(doc, resources, b"Pattern", name).map(|p| resolve(doc, p));
                let dict = match pattern {
                    Some(Object::Dictionary(dict)) => dict,
                    Some(Object::Stream(stream)) => &stream.dict,
                    _ => return Err("Can't read this PDF (missing pattern)".into()),
                };
                if get(doc, dict, b"PatternType").and_then(number) != Some(2.0) {
                    return Err(unsupported("a repeating pattern"));
                }
                let shading = get(doc, dict, b"Shading").ok_or("Can't read this PDF (missing gradient)")?;
                let own = get(doc, dict, b"Matrix").map(|m| numbers(doc, m)).and_then(|m| <[f64; 6]>::try_from(m).ok());
                let matrix = own.map_or(IDENTITY, Matrix).then(base);
                paint.shade = Some(self.shade_of(shading, matrix)?);
                Ok(())
            }
            _ => paint.set(values),
        }
    }

    /// A gradient placed on the sheet this way, read once.
    fn shade_of(&mut self, object: &'a Object, matrix: Matrix) -> Result<usize> {
        let key = (std::ptr::from_ref(resolve(self.doc, object)) as usize, matrix.0.map(f64::to_bits));
        if let Some(&at) = self.known_shades.get(&key) {
            return Ok(at);
        }
        let rgb = self.sheet.rgb;
        let shade = Shade::new(self.doc, object, matrix, &|base, values| plain_ink(base, values, rgb))?;
        self.shades.push(shade);
        self.known_shades.insert(key, self.shades.len() - 1);
        Ok(self.shades.len() - 1)
    }

    fn space(&mut self, object: &Object) -> Space {
        let key = std::ptr::from_ref(object) as usize;
        if let Some(&known) = self.known_spaces.get(&key) {
            return known;
        }
        let found = self.simple_space(object).unwrap_or_else(|| match ColourSpace::parse(self.doc, object) {
            Some(space) => {
                let base = space.base();
                self.spaces.push(space);
                Space::Custom(self.spaces.len() - 1, base)
            }
            None if object.as_array().is_ok_and(|list| list.first().is_some_and(|o| o.as_name().is_ok_and(|n| n == b"Pattern"))) => {
                Space::Pattern
            }
            None => Space::Other,
        });
        self.known_spaces.insert(key, found);
        found
    }

    fn simple_space(&self, object: &Object) -> Option<Space> {
        let find = || -> Option<Space> {
            let list = object.as_array().ok()?;
            let at = |i: usize| list.get(i).map(|o| resolve(self.doc, o));
            match at(0)?.as_name().ok()? {
                b"ICCBased" => {
                    let stream = at(1)?.as_stream().ok()?;
                    if crate::space::is_lab_profile(stream) {
                        return None;
                    }
                    match get(self.doc, &stream.dict, b"N").and_then(number)? as i32 {
                        4 => Some(Space::Cmyk),
                        3 => Some(Space::Rgb),
                        1 => Some(Space::Gray),
                        _ => None,
                    }
                }
                b"CalRGB" => Some(Space::Rgb),
                // Painted white, whatever it would look like.
                b"Separation" if at(1).and_then(|name| name.as_name().ok()).is_some_and(is_white_spot) => {
                    Some(Space::Spot([0.0; 4], [0.0; 4]))
                }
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
        find()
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

    fn fill(&mut self, shape: &tiny_skia::Path, rule: FillRule, paint: Paint, clip: &Option<Arc<Mask>>) -> Result<()> {
        self.paint_shape(shape, rule, paint, clip, false)
    }

    /// Fills a shape, or takes away what is under it.
    fn paint_shape(
        &mut self,
        shape: &tiny_skia::Path,
        rule: FillRule,
        paint: Paint,
        clip: &Option<Arc<Mask>>,
        is_hole: bool,
    ) -> Result<()> {
        let shade_rgb = paint.shade.is_some_and(|at| self.shades[at].base == Base::Rgb);
        self.was_rgb |= (matches!(paint.space, Space::Rgb | Space::Custom(_, Base::Rgb)) || shade_rgb) && !is_hole;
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
        // The rich black of the sheet template, or a spot colour that looks like a lighter
        // one, such as the IHT BLACK of the mask.
        let (least, most) = (c.min(m).min(y), c.max(m).max(y));
        // Those only close to the edge of the sheet, where marks are.
        let edge = 3.8 / 2.54 * self.dpi as f32;
        let near_edge = b.left() < edge || b.top() < edge || b.right() > w - edge || b.bottom() > h - edge;
        // Some templates have plain black targets in the corners, where artwork never is.
        let corner = 1.2 / 2.54 * self.dpi as f32;
        let in_corner = (b.right() <= corner || b.left() >= w - corner) && (b.bottom() <= corner || b.top() >= h - corner);
        // The lighter black, 30 % of each under full black, also when it is no spot colour.
        let lighter = least > 60.0 && most - least < 40.0 && near_edge;
        let black = match paint.space {
            Space::Spot(..) => lighter,
            _ => least > 100.0 || in_corner || lighter,
        };
        // Some templates also have a long line along an edge, in that black.
        let (across, down) = (b.width() / w, b.height() / h);
        let edge_line = lighter && (b.height() <= max && across > 0.5 || b.width() <= max && down > 0.5);
        let small = b.width() <= max && b.height() <= max;
        let is_mark = paint.shade.is_none() && (self.is_apart || (small || edge_line) && k > 250.0 && black);
        self.shapes |= !is_mark && !is_hole;
        let area = [left as usize, top as usize, right as usize, bottom as usize];
        let all_white = self.white && !is_mark && !is_hole;
        let field = paint.shade.filter(|_| !all_white).map(|at| self.shades[at].field(area));
        let mut paint = paint;
        if !is_mark && !is_hole && paint.shade.is_none() {
            // Also the smallest shapes, so that their colour can be changed too.
            let covered = cover.data().iter().filter(|&&v| v > 127).count();
            *self.tally.entry(paint.ink.map(|v| v.round().clamp(0.0, 255.0) as u8)).or_default() += covered.max(1);
            if let Some(ink) = edit::recoloured(&self.recolour, paint.ink) {
                paint.ink = ink;
            }
        }
        if all_white {
            paint.ink = [0.0; 4];
        }

        let (start, first, width) = (top as usize, left as usize, self.sheet.width);
        let clip = clip.as_deref().map(Mask::data);
        let opacity_at = |row: usize, x: usize| {
            let opacity = f32::from(cover.data()[row * wide + x]) / 255.0 * paint.opacity;
            match clip {
                Some(clip) => opacity * (f32::from(clip[(start + row) * width + first + x]) / 255.0),
                None => opacity,
            }
        };
        if is_mark && !is_hole {
            let [c, m, y, k] = paint.ink.map(|v| (v + 0.5) as u8);
            for (row, x) in (0..high).flat_map(|row| (0..wide).map(move |x| (row, x))) {
                let opacity = opacity_at(row, x);
                if opacity > 0.0 {
                    let mark: Pixel = [c, m, y, k, (opacity * 255.0 + 0.5) as u8];
                    let list = if self.is_apart { &mut self.apart } else { &mut self.sheet.marks };
                    list.push(((start + row) * width + first + x, mark));
                }
            }
        }
        let number = self.parts.as_ref().and_then(|parts| parts.list.last()).map(|part| part.number as u32);
        // Where a colour covers all of what is under it, the pixel is always this one.
        let full: Option<Pixel> = (field.is_none() && !is_hole && !is_mark && paint.blend == Blend::Normal).then(|| {
            let mut pixel = [0; 5];
            paint_over(&mut pixel, paint.ink, 1.0);
            pixel
        });
        // One row of it. Gives what the part covers there: from, to and how many pixels.
        let paint_row = |row: usize, pixels: &mut [Pixel], owners: Option<&mut [u32]>| {
            let pixels = &mut pixels[first..first + wide];
            let mut owners = owners.map(|owners| &mut owners[first..first + wide]);
            let mut covered = (usize::MAX, 0, 0);
            for (x, pixel) in pixels.iter_mut().enumerate() {
                let opacity = opacity_at(row, x);
                if opacity <= 0.0 {
                    continue;
                }
                let ink = match &field {
                    None => paint.ink,
                    Some(field) => match field.at(first + x, start + row) {
                        Some(ink) => ink,
                        None => continue,
                    },
                };
                if is_hole {
                    pixel[4] = ((1.0 - opacity) * f32::from(pixel[4]) + 0.5) as u8;
                    if pixel[4] == 0 {
                        *pixel = [0; 5];
                        owners.iter_mut().for_each(|owners| owners[x] = NO_PART);
                    }
                    continue;
                }
                match full {
                    Some(full) if opacity >= 1.0 => *pixel = full,
                    // Marks are painted later.
                    _ if is_mark => {}
                    _ => blend_over(pixel, ink, opacity, paint.blend),
                }
                if opacity > 0.5
                    && let Some(number) = number
                {
                    owners.iter_mut().for_each(|owners| owners[x] = number);
                    covered = (covered.0.min(first + x), first + x + 1, covered.2 + 1);
                }
            }
            (covered.2 > 0).then_some(([covered.0, start + row, covered.1, start + row + 1], covered.2))
        };
        let both = |a: ([usize; 4], usize), b: ([usize; 4], usize)| (join(a.0, b.0), a.1 + b.1);

        let lines = start * width..(start + high) * width;
        let owners = match &mut self.parts {
            Some(parts) if !parts.at.is_empty() => &mut parts.at[lines.clone()],
            _ => &mut [][..],
        };
        let rows = &mut self.sheet.pixels[lines];
        let covered = if wide * high < LARGE_SHAPE {
            let mut owners = owners.chunks_mut(width);
            rows.chunks_mut(width).enumerate().filter_map(|(row, pixels)| paint_row(row, pixels, owners.next())).reduce(both)
        } else if owners.is_empty() {
            rows.par_chunks_mut(width).enumerate().filter_map(|(row, pixels)| paint_row(row, pixels, None)).reduce_with(both)
        } else {
            let rows = rows.par_chunks_mut(width).zip(owners.par_chunks_mut(width)).enumerate();
            rows.filter_map(|(row, (pixels, owners))| paint_row(row, pixels, Some(owners))).reduce_with(both)
        };
        if let Some((area, count)) = covered
            && let Some(part) = self.parts.as_mut().and_then(|parts| parts.list.last_mut())
        {
            part.area = join(part.area, area);
            part.covers += count;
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
            let Ok(text) = part.as_str() else { continue };
            for (code, single) in font.codes(text) {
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
                let space = if single && code == u32::from(b' ') { t.word_space } else { 0.0 };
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
                if !self.next_part(true) {
                    return Ok(());
                }
                let mut picture = self.unpack(stream)?;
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
                // A group that is see-through or blended as a whole is drawn by itself first.
                let (opacity, blend) = (now.fill.opacity, now.fill.blend);
                let alone = stream.dict.has(b"Group") && (opacity < 1.0 || blend != Blend::Normal);
                let mut inner = now.clone();
                // An opacity mask from outside is for the group as a whole, and stays.
                inner.unmasked = None;
                if alone {
                    // What is in it starts afresh.
                    (inner.fill.opacity, inner.line.opacity) = (1.0, 1.0);
                    (inner.fill.blend, inner.line.blend) = (Blend::Normal, Blend::Normal);
                }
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
                // Untouched memory costs nothing, so a layer as large as the sheet is fine.
                let size = self.sheet.pixels.len();
                let under = alone.then(|| std::mem::replace(&mut self.sheet.pixels, vec![[0; 5]; size]));
                self.depth += 1;
                let result = self.run(&bytes, resources, inner);
                self.depth -= 1;
                if let Some(under) = under {
                    let layer = std::mem::replace(&mut self.sheet.pixels, under);
                    self.sheet.pixels.par_iter_mut().zip(layer).filter(|(_, over)| over[4] > 0).for_each(|(pixel, over)| {
                        let [c, m, y, k, a] = over;
                        blend_over(pixel, [c, m, y, k].map(f32::from), f32::from(a) / 255.0 * opacity, blend);
                    });
                }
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
        let number = self.parts.as_ref().and_then(|parts| parts.list.last()).map_or(NO_PART, |part| part.number as u32);
        let counting = self.parts.is_some();
        let mut owners: Vec<Option<&mut [u32]>> = match &mut self.parts {
            Some(parts) if !parts.at.is_empty() => parts.at[top * width..bottom * width].chunks_mut(width).map(Some).collect(),
            _ => (top..bottom).map(|_| None).collect(),
        };
        let rows = &mut self.sheet.pixels[top * width..bottom * width];
        let [a, b, c, d, ..] = [a, b, c, d].map(f64::abs);
        let (wide, high) = (self.sheet.width as f64, self.sheet.height as f64);
        // Upright, or turned by a quarter. Then every column of the sheet always takes the same
        // ones along one side of the picture, and every row along the other.
        let turned = a * wide < 1e-4 && d * high < 1e-4;
        let columns = (turned || b * wide < 1e-4 && c * high < 1e-4).then(|| {
            let middle = (top + bottom) as f64 / 2.0;
            let centres = (left..right).map(|x| back.apply(x as f64 + 0.5, middle));
            match turned {
                false => Columns::new(centres.map(|(u, _)| u), spread_x, picture.width),
                true => Columns::new(centres.map(|(_, v)| v), spread_y, picture.height),
            }
        });
        // Several rows at once, as those of a turned picture are next to each other in it.
        let paint_rows = |lines: &mut Lines, (band, (pixels, owners)): (usize, (&mut [Pixel], &mut [Option<&mut [u32]>]))| {
            let first = top + band * BAND;
            let clip_of = |y: usize| now.clip.as_ref().map(|mask| &mask.data()[y * width..][..width]);
            let is_clipped = |clip: Option<&[u8]>, x: usize| clip.is_some_and(|clip| clip[x] == 0);
            let count = pixels.len() / width;
            let mut used = 0..0;
            if let Some(columns) = &columns {
                for y in first..first + count {
                    let is_open = |x: &usize| !is_clipped(clip_of(y), *x);
                    if let Some((from, to)) = (left..right).find(is_open).zip((left..right).rfind(is_open)) {
                        used = both(used, columns.used(from - left..to + 1 - left));
                    }
                }
                let place = |line: usize, weights: &mut Weights| {
                    let (u, v) = back.apply((left + right) as f64 / 2.0, (first + line) as f64 + 0.5);
                    match turned {
                        true => weights.place(u, spread_x, picture.width),
                        false => weights.place(v, spread_y, picture.height),
                    }
                };
                lines.weights.iter_mut().enumerate().for_each(|(line, weights)| place(line, weights));
                lines.sums.clear();
                lines.sums.resize(used.len() * count, ([0.0; 4], 0.0));
                match turned {
                    true => picture.columns(&lines.weights[..count], used.clone(), &mut lines.sums),
                    false => picture.rows(&lines.weights[..count], used.clone(), &mut lines.sums),
                }
            }

            let (mut area, mut covers) = ([usize::MAX, usize::MAX, 0, 0], 0);
            for (row, (pixels, owners)) in pixels.chunks_mut(width).zip(owners).enumerate() {
                let y = first + row;
                let clip = clip_of(y);
                let white = self.white;
                let mut put = |x: usize, ink: [f32; 4], opacity: f32| {
                    let ink = if white { [0.0; 4] } else { ink };
                    let clip = clip.map_or(255, |clip| clip[x]);
                    let opacity = opacity * f32::from(clip) / 255.0 * now.fill.opacity;
                    blend_over(&mut pixels[x], ink, opacity, now.fill.blend);
                    if opacity > 0.5 && counting {
                        if let Some(owners) = owners {
                            owners[x] = number;
                        }
                        (area, covers) = (join(area, [x, y, x + 1, y + 1]), covers + 1);
                    }
                };
                let Some(columns) = &columns else {
                    let (mut across, mut down) = (Weights::default(), Weights::default());
                    for x in (left..right).filter(|&x| !is_clipped(clip, x)) {
                        let (u, v) = back.apply(x as f64 + 0.5, y as f64 + 0.5);
                        across.place(u, spread_x, picture.width);
                        down.place(v, spread_y, picture.height);
                        if let Some((ink, opacity)) = picture.sample(&across, &down) {
                            put(x, ink, opacity);
                        }
                    }
                    continue;
                };
                let line = &lines.sums[row * used.len()..][..used.len()];
                if line.iter().all(|sum| sum.1 == 0.0) {
                    continue;
                }
                for x in (left..right).filter(|&x| !is_clipped(clip, x)) {
                    let (first, amounts) = columns.at(x - left);
                    let (ink, total) = match amounts {
                        [] => continue,
                        [1.0] => line[first - used.start],
                        _ => {
                            let (mut ink, mut total) = ([0.0_f32; 4], 0.0);
                            for (amount, (part, opacity)) in amounts.iter().zip(&line[first - used.start..]) {
                                (0..4).for_each(|i| ink[i] += amount * part[i]);
                                total += amount * opacity;
                            }
                            (ink, total)
                        }
                    };
                    if total > 0.002 {
                        put(x, ink.map(|v| (v / total).clamp(0.0, 255.0)), total.min(1.0));
                    }
                }
            }
            (area, covers)
        };
        let bands = rows.par_chunks_mut(width * BAND).zip(owners.par_chunks_mut(BAND)).enumerate();
        let painted = bands.map_init(Lines::default, paint_rows);
        let painted = painted.reduce(|| ([usize::MAX, usize::MAX, 0, 0], 0), |a, b| (join(a.0, b.0), a.1 + b.1));
        if let Some(part) = self.parts.as_mut().and_then(|parts| parts.list.last_mut()) {
            (part.area, part.covers) = painted;
        }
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

/// The same for many sheet pixels next to each other.
struct Columns {
    /// The first one for each, and where its amounts start.
    first: Vec<(usize, usize)>,
    amounts: Vec<f32>,
}

impl Columns {
    fn new(centres: impl Iterator<Item = f64>, spread: f64, size: usize) -> Self {
        let (mut first, mut amounts, mut weights) = (Vec::new(), Vec::new(), Weights::default());
        for centre in centres {
            weights.place(centre, spread, size);
            first.push((weights.first, amounts.len()));
            amounts.extend_from_slice(&weights.amounts);
        }
        first.push((0, amounts.len()));
        Self { first, amounts }
    }

    fn at(&self, column: usize) -> (usize, &[f32]) {
        let (first, from) = self.first[column];
        (first, &self.amounts[from..self.first[column + 1].1])
    }

    /// All picture pixels that these need.
    fn used(&self, columns: Range<usize>) -> Range<usize> {
        let each = columns.map(|column| self.at(column)).filter(|(_, amounts)| !amounts.is_empty());
        let each = each.map(|(first, amounts)| first..first + amounts.len());
        each.fold(0..0, both)
    }
}

/// How many rows are painted at once.
const BAND: usize = 8;

/// What those rows need, mixed along one side of the picture.
#[derive(Default)]
struct Lines {
    weights: [Weights; BAND],
    /// The inks times the opacity, and that, one row after the other.
    sums: Vec<([f32; 4], f32)>,
}

/// From the start of the first to the end of the last.
fn both(a: Range<usize>, b: Range<usize>) -> Range<usize> {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b,
        (_, true) => a,
        _ => a.start.min(b.start)..a.end.max(b.end),
    }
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

#[cfg(test)]
pub mod tests {
    use super::*;
    use lopdf::dictionary;

    /// A page of 100 by 80 points with these resources and this content.
    fn page_with(resources: Dictionary, content: &str, doc: &mut Document) {
        page_of(resources, content, [100, 80], doc);
    }

    /// A page of this size, with nothing else.
    pub fn page_with_size(doc: &mut Document, size: [i64; 2], content: &str) {
        page_of(Dictionary::new(), content, size, doc);
    }

    fn page_of(resources: Dictionary, content: &str, [w, h]: [i64; 2], doc: &mut Document) {
        let content = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        let pages = doc.new_object_id();
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => content,
            "MediaBox" => vec![0.into(), 0.into(), w.into(), h.into()],
            "Resources" => resources,
        });
        let all = dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 };
        doc.objects.insert(pages, all.into());
        let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", root);
    }

    #[test]
    fn gradients_spot_colours_and_blending_are_drawn() {
        let mut doc = Document::with_version("1.4");
        let numbers = |v: &[f64]| Object::Array(v.iter().map(|&v| Object::Real(v)).collect());
        // From no cyan on the left to full cyan on the right.
        let to_cyan = dictionary! { "FunctionType" => 2, "Domain" => numbers(&[0.0, 1.0]), "C0" => numbers(&[0.0, 0.0, 0.0, 0.0]), "C1" => numbers(&[1.0, 0.0, 0.0, 0.0]), "N" => 1 };
        let shading = dictionary! { "ShadingType" => 2, "ColorSpace" => "DeviceCMYK", "Coords" => numbers(&[0.0, 0.0, 100.0, 0.0]), "Function" => to_cyan.clone(), "Extend" => vec![true.into(), true.into()] };
        // A spot colour that is half magenta, worked out by a little program.
        let program = doc.add_object(Stream::new(
            dictionary! { "FunctionType" => 4, "Domain" => numbers(&[0.0, 1.0]), "Range" => numbers(&[0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0]) },
            b"{ 0.5 mul 0 exch 0 0 }".to_vec(),
        ));
        let spot = Object::Array(vec!["Separation".into(), "Pink".into(), "DeviceCMYK".into(), program.into()]);
        // A list of two colours: yellow and black.
        let palette = Object::Array(vec!["Indexed".into(), "DeviceCMYK".into(), 1.into(), Object::string_literal(vec![0, 0, 255, 0, 0, 0, 0, 255])]);
        let picture = doc.add_object(Stream::new(
            dictionary! { "Subtype" => "Image", "Width" => 2, "Height" => 1, "BitsPerComponent" => 1, "ColorSpace" => palette },
            vec![0b0100_0000],
        ));
        let multiply = dictionary! { "BM" => "Multiply" };
        let resources = dictionary! {
            "Shading" => dictionary! { "S" => shading },
            "ColorSpace" => dictionary! { "P" => spot },
            "XObject" => dictionary! { "I" => picture },
            "ExtGState" => dictionary! { "M" => multiply },
        };
        // The gradient fills the top half, the spot colour a box below it, and the picture
        // goes over that box on the left, mixed with it.
        let content = "q 0 40 100 40 re W n /S sh Q /P cs 1 scn 0 0 100 40 re f q /M gs 100 0 0 40 0 0 cm /I Do Q";
        page_with(resources, content, &mut doc);
        let drawn = draw_page(&doc, None, false, 72.0, &Edits::default(), false).unwrap();
        let at = |x: usize, y: usize| drawn.sheet.pixels[y * drawn.sheet.width + x];
        // Cyan goes up from left to right.
        let (left, right) = (at(5, 10), at(95, 10));
        assert!(left[0] < 20 && right[0] > 235 && left[4] == 255, "{left:?} {right:?}");
        // Yellow mixed with half magenta on the left, black on half magenta on the right.
        assert_eq!(at(25, 60), [0, 128, 255, 0, 255]);
        assert_eq!(at(75, 60), [0, 128, 0, 255, 255]);
    }

    #[test]
    fn pms_100_can_be_white() {
        for name in [b"PANTONE 100 C".as_slice(), b"PANTONE#20100#20C", b"Pantone 100 U", b"PMS 100", b"PANTONE 100 CP"] {
            assert!(is_pms_100(name), "{}", String::from_utf8_lossy(name));
        }
        for name in [b"PANTONE 1001 C".as_slice(), b"PANTONE 100 C 2", b"PMS 300", b"Pink", b"PANTONE Yellow C"] {
            assert!(!is_pms_100(name), "{}", String::from_utf8_lossy(name));
        }
        // With it on, a box in PMS 100 is white. Its other colour is a Lab one.
        let mut doc = Document::with_version("1.4");
        let numbers = |v: &[f64]| Object::Array(v.iter().map(|&v| Object::Real(v)).collect());
        let lab = Object::Array(vec!["Lab".into(), dictionary! { "WhitePoint" => numbers(&[0.9505, 1.0, 1.089]) }.into()]);
        let tint = dictionary! { "FunctionType" => 2, "Domain" => numbers(&[0.0, 1.0]), "C0" => numbers(&[100.0, 0.0, 0.0]), "C1" => numbers(&[91.0, -6.0, 67.0]), "N" => 1 };
        let spot = Object::Array(vec!["Separation".into(), "PANTONE 100 C".into(), lab, tint.into()]);
        page_with(dictionary! { "ColorSpace" => dictionary! { "P" => spot } }, "/P cs 1 scn 10 10 80 60 re f", &mut doc);
        let draw = || {
            let drawn = draw_page(&doc, None, false, 72.0, &Edits::default(), false).unwrap();
            drawn.sheet.pixels[40 * drawn.sheet.width + 50]
        };
        let yellow = draw();
        assert!(yellow[2] > 60 && yellow[4] == 255, "{yellow:?}");
        set_pms_100_white(true);
        let white = draw();
        set_pms_100_white(false);
        assert_eq!(white, [0, 0, 0, 0, 255]);
    }

    #[test]
    fn true_type_text_is_drawn() {
        let windows = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let Ok(arial) = std::fs::read(format!(r"{windows}\Fonts\arial.ttf")) else { return };
        let mut doc = Document::with_version("1.4");
        let file = doc.add_object(Stream::new(Dictionary::new(), arial));
        let about = doc.add_object(dictionary! { "Type" => "FontDescriptor", "FontName" => "ArialMT", "FontFile2" => file });
        let widths = Object::Array((32..=126).map(|_| 600.into()).collect());
        let font = dictionary! {
            "Type" => "Font", "Subtype" => "TrueType", "BaseFont" => "ArialMT", "Encoding" => "WinAnsiEncoding",
            "FirstChar" => 32, "LastChar" => 126, "Widths" => widths, "FontDescriptor" => about,
        };
        page_with(dictionary! { "Font" => dictionary! { "A" => font } }, "BT /A 60 Tf 10 15 Td (HI) Tj ET", &mut doc);
        let drawn = draw_page(&doc, None, false, 72.0, &Edits::default(), false).unwrap();
        let at = |x: usize, y: usize| drawn.sheet.pixels[y * drawn.sheet.width + x][4];
        // The left leg of the H, and the gap in the middle of it.
        assert!(at(16, 45) > 200 && at(26, 45) == 0, "{} {}", at(16, 45), at(26, 45));
        // The I comes after the width the file gives the H.
        assert!(at(54, 45) > 200 && at(50, 45) == 0, "{} {}", at(54, 45), at(50, 45));
    }

    #[test]
    fn lab_yellow_stays_yellow() {
        let mut doc = Document::with_version("1.4");
        let numbers = |v: &[f64]| Object::Array(v.iter().map(|&v| Object::Real(v)).collect());
        let lab = Object::Array(vec!["Lab".into(), dictionary! { "WhitePoint" => numbers(&[0.9642, 1.0, 0.8249]), "Range" => numbers(&[-128.0, 127.0, -128.0, 127.0]) }.into()]);
        // Pantone yellow as Illustrator saves it: a spot ink shown as Lab.
        let tint = dictionary! { "FunctionType" => 2, "Domain" => numbers(&[0.0, 1.0]), "C0" => numbers(&[100.0, 0.0, 0.0]), "C1" => numbers(&[89.0, -5.0, 93.0]), "N" => 1 };
        let spot = Object::Array(vec!["Separation".into(), "PANTONE Yellow C".into(), lab.clone(), tint.clone().into()]);
        let inks = Object::Array(vec!["DeviceN".into(), vec!["PANTONE Yellow C".into()].into(), lab.clone(), tint.clone().into()]);
        // Illustrator also keeps the Lab in a colour profile, which only says it has three numbers.
        let mut profile = vec![0u8; 128];
        profile[16..20].copy_from_slice(b"Lab ");
        let profile = doc.add_object(Stream::new(dictionary! { "N" => 3, "Alternate" => lab.clone() }, profile));
        let in_profile = Object::Array(vec!["ICCBased".into(), profile.into()]);
        let profiled = Object::Array(vec!["Separation".into(), "PANTONE Yellow C".into(), in_profile, tint.clone().into()]);
        // A Lab picture, as Photoshop saves it, with and without its levels.
        let pixels = vec![227u8, 123, 221, 227, 123, 221];
        let picture = |decode: bool| {
            let mut dict = dictionary! { "Subtype" => "Image", "Width" => 2, "Height" => 1, "BitsPerComponent" => 8, "ColorSpace" => lab.clone() };
            if decode {
                dict.set("Decode", numbers(&[0.0, 100.0, -128.0, 127.0, -128.0, 127.0]));
            }
            Stream::new(dict, pixels.clone())
        };
        let with_levels = doc.add_object(picture(true));
        let without = doc.add_object(picture(false));
        let fade = dictionary! { "FunctionType" => 2, "Domain" => numbers(&[0.0, 1.0]), "C0" => numbers(&[89.0, -5.0, 93.0]), "C1" => numbers(&[89.0, -5.0, 93.0]), "N" => 1 };
        let shading = dictionary! { "ShadingType" => 2, "ColorSpace" => lab.clone(), "Coords" => numbers(&[0.0, 0.0, 100.0, 0.0]), "Function" => fade, "Extend" => vec![true.into(), true.into()] };
        let resources = dictionary! {
            "ColorSpace" => dictionary! { "L" => lab, "S" => spot, "N" => inks, "P" => profiled },
            "XObject" => dictionary! { "A" => with_levels, "B" => without },
            "Shading" => dictionary! { "G" => shading },
        };
        let content = "/L cs 89 -5 93 sc 0 0 10 80 re f /S cs 1 scn 10 0 10 80 re f /N cs 1 scn 20 0 10 80 re f \
                       q 10 0 0 80 30 0 cm /A Do Q q 10 0 0 80 40 0 cm /B Do Q q 50 0 10 80 re W n /G sh Q \
                       /P cs 1 scn 60 0 10 80 re f";
        page_with(resources, content, &mut doc);
        // Measured colour is for print: it becomes CMYK also when RGB is kept.
        for keep_rgb in [false, true] {
            let drawn = draw_page(&doc, None, keep_rgb, 72.0, &Edits::default(), false).unwrap();
            assert!(!drawn.sheet.rgb);
            for x in [5, 15, 25, 35, 45, 55, 65] {
                let [c, m, y, k, opacity] = drawn.sheet.pixels[40 * drawn.sheet.width + x];
                assert!(c < 10 && m < 30 && y > 225 && k == 0 && opacity == 255, "at {x}: {:?}", [c, m, y, k]);
            }
        }
    }

    #[test]
    fn a_colour_can_be_changed_into_another() {
        let mut doc = Document::with_version("1.4");
        // Yellow letters on a black box, the way a white one is sent to be seen.
        page_with(Dictionary::new(), "0 0 0 1 k 10 10 80 60 re f 0 0 1 0 k 30 30 20 20 re f", &mut doc);
        let drawn = draw_page(&doc, None, false, 72.0, &Edits::default(), false).unwrap();
        let inks: Vec<[u8; 4]> = drawn.colours.all.iter().map(|(ink, _)| *ink).collect();
        assert_eq!(inks, [[0, 0, 0, 255], [0, 0, 255, 0]]);
        let edits = Edits { recolour: vec![([0, 0, 255, 0], [0, 0, 0, 0])], ..Edits::default() };
        let drawn = draw_page(&doc, None, false, 72.0, &edits, false).unwrap();
        assert_eq!(drawn.sheet.pixels[40 * 100 + 40], [0, 0, 0, 0, 255]);
        assert_eq!(drawn.sheet.pixels[20 * 100 + 20], [0, 0, 0, 255, 255]);
        // The list stays as the file has it.
        assert_eq!(drawn.colours.all[1].0, [0, 0, 255, 0]);
    }

    #[test]
    fn a_logo_made_white_stays_when_a_white_background_is_taken_away() {
        let mut doc = Document::with_version("1.4");
        // A black logo on white paper that is part of the file.
        page_with(Dictionary::new(), "0 0 0 0 k 0 0 100 80 re f 0 0 0 1 k 30 30 20 20 re f", &mut doc);
        let cut = edit::Cut { points: vec![[0.05, 0.05]], ..edit::Cut::default() };
        let edits = Edits { cut, white: true, ..Edits::default() };
        let mut sheet = draw_page(&doc, None, false, 72.0, &edits, false).unwrap().sheet;
        let judge = judge(&doc, None, false, 72.0, &edits);
        assert!(judge.is_some());
        cut_sheet_by(&mut sheet, judge.as_ref(), &edits, 1.0);
        let at = |x: usize, y: usize| sheet.pixels[y * sheet.width + x];
        assert_eq!(at(40, 40), [0, 0, 0, 0, 255], "the logo is white");
        assert_eq!(at(5, 5)[4], 0, "the paper is gone");
        // Judged by its own colours, it would be gone with the paper.
        let mut alone = draw_page(&doc, None, false, 72.0, &edits, false).unwrap().sheet;
        cut_sheet(&mut alone, &edits, 1.0);
        assert_eq!(alone.pixels[40 * alone.width + 40][4], 0);
    }

    #[test]
    fn registration_marks_can_be_left_out() {
        let mut doc = Document::with_version("1.4");
        // A logo, and a small box in the rich black of the sheet template.
        page_with(Dictionary::new(), "1 0 0 0 k 30 20 40 40 re f 0.6 0.6 0.6 1 k 2 2 8 8 re f", &mut doc);
        let drawn = draw_page(&doc, None, false, 72.0, &Edits::default(), false).unwrap();
        assert!(drawn.found_marks && !drawn.sheet.marks.is_empty());
        let edits = Edits { no_marks: true, ..Edits::default() };
        let drawn = draw_page(&doc, None, false, 72.0, &edits, false).unwrap();
        assert!(drawn.found_marks && drawn.sheet.marks.is_empty());
        // The logo stays, and nothing is left where the mark was.
        let at = |x: usize, y: usize| drawn.sheet.pixels[y * drawn.sheet.width + x];
        assert_eq!(at(50, 40)[0], 255);
        assert_eq!(at(5, 75)[4], 0);
    }

    #[test]
    fn a_mark_that_leaves_a_hole_is_gone() {
        let mut doc = Document::with_version("1.4");
        // The whole page in one colour, with a mark on it.
        page_with(Dictionary::new(), "1 0 0 0 k 0 0 500 500 re f 0.6 0.6 0.6 1 k 2 2 8 8 re f", &mut doc);
        let edits = Edits { holes: vec![1], ..Edits::default() };
        let drawn = draw_page(&doc, None, false, 72.0, &edits, true).unwrap();
        let at = |x: usize, y: usize| y * drawn.sheet.width + x;
        assert!(drawn.sheet.marks.is_empty());
        assert_eq!(drawn.sheet.pixels[at(5, drawn.sheet.height - 5)], [0; 5]);
        assert_eq!(drawn.sheet.pixels[at(50, 40)], [255, 0, 0, 0, 255]);
        let parts = drawn.parts.unwrap();
        assert_eq!((parts.at[at(5, drawn.sheet.height - 5)], parts.at[at(50, 40)]), (NO_PART, 0));
    }

    #[test]
    fn plain_black_targets_in_the_corners_are_marks() {
        let mut doc = Document::with_version("1.4");
        // A ring with a cross in each corner of a sheet of 300 by 200 points, in plain black,
        // a black label along the left edge, and a black logo.
        let target = |x: f64, y: f64| format!("{} {} 15 15 re {} {} 13 13 re f {} {} 0.85 15 re f {} {} 15 0.85 re f ", x, y, x + 1.0, y + 1.0, x + 7.0, y, x, y + 7.0);
        let mut content = String::from("0 0 0 1 k ");
        for (x, y) in [(1.0, 1.0), (284.0, 1.0), (1.0, 184.0), (284.0, 184.0)] {
            content += &target(x, y);
        }
        content += "2 90 6 20 re f 100 60 100 80 re f";
        page_of(Dictionary::new(), &content, [300, 200], &mut doc);
        let edits = Edits { no_marks: true, ..Edits::default() };
        let drawn = draw_page(&doc, None, false, 72.0, &edits, false).unwrap();
        assert!(drawn.found_marks);
        let at = |x: usize, y: usize| drawn.sheet.pixels[y * drawn.sheet.width + x];
        for (x, y) in [(1, 1), (8, 8), (291, 8), (8, 191), (291, 191)] {
            assert_eq!(at(x, y)[4], 0, "at {x},{y}");
        }
        assert_eq!(at(5, 100), [0, 0, 0, 255, 255]);
        assert_eq!(at(150, 100), [0, 0, 0, 255, 255]);
    }

    #[test]
    fn a_see_through_group_is_laid_on_as_a_whole() {
        let mut doc = Document::with_version("1.4");
        // Two black boxes that overlap, in a group that is half see-through.
        let group = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 100.into(), 80.into()], "Group" => dictionary! { "S" => "Transparency" } },
            b"0 0 0 1 k 0 0 60 80 re f 40 0 60 80 re f".to_vec(),
        ));
        let resources = dictionary! { "XObject" => dictionary! { "G" => group }, "ExtGState" => dictionary! { "H" => dictionary! { "ca" => 0.5 } } };
        page_with(resources, "/H gs /G Do", &mut doc);
        let drawn = draw_page(&doc, None, false, 72.0, &Edits::default(), false).unwrap();
        let at = |x: usize| drawn.sheet.pixels[10 * drawn.sheet.width + x];
        // Where they overlap it is as see-through as elsewhere.
        assert_eq!(at(20), [0, 0, 0, 255, 128]);
        assert_eq!(at(50), [0, 0, 0, 255, 128]);
    }

    /// A page with one picture of 40 by 30 pixels, partly see-through.
    fn page(place: [f64; 6]) -> Document {
        let mut doc = Document::with_version("1.4");
        let picture = |space: &str| {
            dictionary! { "Subtype" => "Image", "Width" => 40, "Height" => 30, "BitsPerComponent" => 8, "ColorSpace" => space }
        };
        let opacity = (0..1200).map(|i| if i % 40 < 12 { 0 } else { (i * 11 % 256) as u8 }).collect();
        let mask = doc.add_object(Stream::new(picture("DeviceGray"), opacity));
        let mut about = picture("DeviceCMYK");
        about.set("SMask", mask);
        let inks = (0..4800).map(|i| (i * i % 253) as u8).collect();
        let picture = doc.add_object(Stream::new(about, inks));
        let place = place.map(|v| format!("{v:.9}")).join(" ");
        let content = format!("q 10 10 70 50 re W n {place} cm /A Do Q {place} cm /A Do");
        let content = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        let pages = doc.new_object_id();
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => content,
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 80.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "A" => picture } },
        });
        let all = dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 };
        doc.objects.insert(pages, all.into());
        let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", root);
        doc
    }

    #[test]
    fn upright_and_turned_pictures_look_like_any_other() {
        let places = [[70.0, 0.0, 0.0, 50.0, 5.3, 7.1], [0.0, 61.0, -75.0, 0.0, 90.2, 8.0], [9.0, 0.0, 0.0, -7.0, 30.0, 40.0]];
        for place in places {
            // So little that it makes no difference, but enough to be worked out pixel by pixel.
            let mut askew = place;
            askew[if place[0] == 0.0 { 0 } else { 1 }] += 4e-4;
            let [quick, slow] = [place, askew].map(|place| {
                let drawn = draw_page(&page(place), None, false, 72.0, &Edits::default(), false).unwrap();
                drawn.sheet.pixels
            });
            assert!(quick.iter().filter(|pixel| pixel[4] > 0).count() > 20);
            for (a, b) in quick.iter().zip(&slow) {
                // Where hardly anything is, the colour can be anything.
                let off = (0..5).filter(|&i| i == 4 || a[4] > 20).map(|i| a[i].abs_diff(b[i])).max();
                assert!(off <= Some(2), "{a:?} {b:?}");
            }
        }
    }
}
