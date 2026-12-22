//! Saves the sheet as a PDF laid out like the ones Photoshop makes: one CMYK or RGB
//! picture with a transparency mask. The picture is stored without any loss.

use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

use flate2::{Compress, Compression, FlushCompress, Status};
use rayon::prelude::*;

use crate::{
    settings::LineUp,
    sheet::{DPI, Pixel, Sheet},
    trace::{Point, Segment, Shape},
    vector::Drawing,
};

/// Marks the files made by this app.
pub const SIGNATURE: &str = "(Bleed Maker)";
/// And those that are artwork themselves, to be opened again.
const ARTWORK: &str = "(Bleed Maker artwork)";

pub fn save_pdf(sheet: &Sheet, to: &Path) -> std::io::Result<()> {
    save_picture(sheet, None, DPI, SIGNATURE, to)
}

/// Saves a sheet with this many pixels per inch as artwork, to open again.
pub fn save_artwork(sheet: &Sheet, dpi: f64, to: &Path) -> std::io::Result<()> {
    save_picture(sheet, None, dpi, ARTWORK, to)
}

/// Saves shapes as artwork, to open again.
pub fn save_shapes(drawing: &Drawing, to: &Path) -> std::io::Result<()> {
    save_layers(&[("Artwork", Art::Vector(drawing))], None, None, None, ARTWORK, to)
}

/// `around` is a path that everything outside of is left out.
fn save_picture(sheet: &Sheet, around: Option<&[Shape]>, dpi: f64, signature: &str, to: &Path) -> std::io::Result<()> {
    let (w, h) = (sheet.width, sheet.height);
    let (wide, high) = (w as f64 * 72.0 / dpi, h as f64 * 72.0 / dpi);
    let around = around.map(|shapes| clip(shapes, high)).unwrap_or_default();
    let page = format!("q\n{around}{wide:.6} 0 0 {high:.6} 0 0 cm\n/Im0 Do\nQ\n");
    let [inks, opacity] = pictures(sheet, 6);
    let (name, channels) = colours(sheet);
    let spaces = match sheet.profile {
        Some(_) => format!(" /ColorSpace << /Default{name} [/ICCBased 8 0 R] >>"),
        None => String::new(),
    };
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {wide:.6} {high:.6}] /Contents 4 0 R \
             /Resources << /XObject << /Im0 5 0 R >>{spaces} >> >>"
        )
        .into_bytes(),
        if around.is_empty() { stream("", page.as_bytes()) } else { zipped(&page)? },
        inks,
        opacity,
        format!("<< /Producer {signature} >>").into_bytes(),
    ];
    if let Some(profile) = &sheet.profile {
        objects.push(stream(&format!("/N {channels}"), profile));
    }

    save_objects(&objects, signature, to)
}

/// What a PDF calls the colours of a sheet, and how many there are.
fn colours(sheet: &Sheet) -> (&'static str, usize) {
    if sheet.rgb { ("RGB", 3) } else { ("CMYK", 4) }
}

fn points(pixels: usize) -> f64 {
    pixels as f64 * 72.0 / DPI
}

fn stream(head: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<< {head} /Length {} >>\nstream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}

fn zipped(page: &str) -> std::io::Result<Vec<u8>> {
    let mut zip = flate2::write::ZlibEncoder::new(Vec::new(), Compression::best());
    zip.write_all(page.as_bytes())?;
    Ok(stream("/Filter /FlateDecode", &zip.finish()?))
}

/// The colours of a sheet and its opacity, which is object number `opacity_at`.
fn pictures(sheet: &Sheet, opacity_at: usize) -> [Vec<u8>; 2] {
    let (w, h) = (sheet.width, sheet.height);
    let picture = |space: &str, channels: usize, extra: &str, data: &[u8]| {
        let head = format!(
            "/Type /XObject /Subtype /Image /Width {w} /Height {h} /BitsPerComponent 8 \
             /ColorSpace /{space} /Filter /FlateDecode /DecodeParms << /Predictor 2 \
             /Colors {channels} /BitsPerComponent 8 /Columns {w} >>{extra}"
        );
        stream(&head, data)
    };
    let (name, channels) = colours(sheet);
    let (inks, opacity) = rayon::join(
        || match sheet.rgb {
            true => compress(sheet, |&[c, m, y, ..]| [255 - c, 255 - m, 255 - y]),
            false => compress(sheet, |&[c, m, y, k, _]| [c, m, y, k]),
        },
        || compress(sheet, |pixel| [pixel[4]]),
    );
    [
        picture(&format!("Device{name}"), channels, &format!(" /SMask {opacity_at} 0 R"), &inks),
        picture("DeviceGray", 1, "", &opacity),
    ]
}

/// The artwork of a file: pixels, or shapes that each have one colour.
#[derive(Clone, Copy)]
pub enum Art<'a> {
    Picture(&'a Sheet),
    Vector(&'a Drawing),
    /// Each logo as a picture of its own, in a group of its own, and all of them in one
    /// group.
    Grouped(&'a Group<'a>),
    /// A picture or group with the vector artwork on top.
    WithVector(&'a Art<'a>, Vector<'a>),
}

/// Vector artwork kept as it was, and where it goes.
#[derive(Clone, Copy)]
pub struct Vector<'a> {
    pub kept: &'a crate::keep::Kept,
    /// Only inside these: left, top, right and bottom, in pixels of the sheet.
    pub clip: &'a [[usize; 4]],
    /// The part of the sheet that is saved, in pixels.
    pub area: [usize; 4],
    /// Where the page goes on the sheet: pixels of the sheet for a point of the page, and
    /// where the top left corner of the page is, in pixels.
    pub place: [f64; 3],
}

/// The page at its own size, its corner on that of the sheet.
pub const OWN_PLACE: [f64; 3] = [DPI / 72.0, 0.0, 0.0];

impl Vector<'_> {
    /// The shapes of a traced mask that are outside the logos, such as registration marks,
    /// which the vector artwork doesn't have.
    fn outside(&self, mask: &[Shape]) -> Vec<Shape> {
        let [left, top, ..] = self.area;
        let apart = |&[l, t, r, b]: &[usize; 4]| self.clip.iter().all(|c| r + left <= c[0] || c[2] <= l + left || b + top <= c[1] || c[3] <= t + top);
        mask.iter().filter(|shape| crate::vector::bounds(std::iter::once(*shape)).is_some_and(|b| apart(&b))).cloned().collect()
    }

    /// Draws the form with this name.
    fn draw(&self, name: &str) -> String {
        let [left, top, _, bottom] = self.area;
        let high = points(bottom - top);
        let clip: String = self
            .clip
            .iter()
            .map(|&[l, t, r, b]| {
                let (x, y) = (points(l) - points(left), high - (points(b) - points(top)));
                format!("{x:.4} {y:.4} {:.4} {:.4} re\n", points(r - l), points(b - t))
            })
            .collect();
        let clip = if clip.is_empty() { String::new() } else { format!("{clip}W n\n") };
        // The top of the page is where `place` says, on the sheet.
        let [per_point, x, y] = self.place;
        let times = per_point * 72.0 / DPI;
        let to_points = |pixels: f64| pixels * 72.0 / DPI;
        let (dx, dy) = (to_points(x) - points(left), high + points(top) - to_points(y) - self.kept.high * times);
        format!("q\n{clip}{times:.8} 0 0 {times:.8} {dx:.6} {dy:.6} cm\n/{name} Do\nQ\n")
    }
}

/// The logos of a sheet, each with its place on it.
pub struct Group<'a> {
    pub sheet: &'a Sheet,
    pub pieces: Vec<(Sheet, [usize; 2])>,
}

impl Art<'_> {
    /// All of it as one picture or drawing.
    pub fn sheet(&self) -> std::borrow::Cow<'_, Sheet> {
        match self {
            Art::Picture(sheet) => std::borrow::Cow::Borrowed(*sheet),
            Art::Grouped(group) => std::borrow::Cow::Borrowed(group.sheet),
            Art::Vector(drawing) => std::borrow::Cow::Owned(drawing.to_sheet()),
            Art::WithVector(art, _) => art.sheet(),
        }
    }
}

/// Saves the artwork on its own. `around` is the path to put around it, if it gets one.
pub fn save_art(art: Art, around: Option<&[Shape]>, to: &Path) -> std::io::Result<()> {
    match art {
        Art::Picture(sheet) => save_picture(sheet, around, DPI, SIGNATURE, to),
        Art::Vector(_) | Art::Grouped(_) | Art::WithVector(..) => save_layers(&[("Artwork", art)], around, None, None, SIGNATURE, to),
    }
}

/// Saves artwork and its mask on one page, as layers with names, the lowest first. The
/// mask lies on top. It is set to overprint, so it only ends up on the plate of its own spot
/// colour, and the artwork below stays whole on the others. `around` goes around the
/// highest artwork.
pub fn save_together(
    arts: &[(&str, Art)],
    around: Option<&[Shape]>,
    mask: Option<(&[Shape], LineUp)>,
    mask_vector: Option<Vector>,
    to: &Path,
) -> std::io::Result<()> {
    save_layers(arts, around, mask, mask_vector, SIGNATURE, to)
}

fn save_layers(
    arts: &[(&str, Art)],
    around: Option<&[Shape]>,
    mask: Option<(&[Shape], LineUp)>,
    mask_vector: Option<Vector>,
    signature: &str,
    to: &Path,
) -> std::io::Result<()> {
    let (w, h) = match arts[0].1 {
        Art::Picture(sheet) => (sheet.width, sheet.height),
        Art::Grouped(group) => (group.sheet.width, group.sheet.height),
        Art::Vector(drawing) => (drawing.width, drawing.height),
        Art::WithVector(art, _) => (art.sheet().width, art.sheet().height),
    };
    let (wide, high) = (points(w), points(h));
    let (mut page, mut spaces, mut extra) = (String::new(), String::new(), String::new());
    // The first seven have a fixed number, and are filled in at the end.
    let mut objects: Vec<Vec<u8>> = vec![Vec::new(); 7];
    let mut filled = Vec::new();
    let mut add = |object: Vec<u8>| {
        objects.push(object);
        objects.len()
    };
    // Only worth a name when there are more of them.
    let names: Vec<&str> = arts.iter().map(|(name, _)| *name).chain(mask.map(|_| "Mask")).collect();
    let layered = names.len() > 1;
    let mut root = String::new();
    if layered {
        let layers: Vec<String> =
            names.iter().map(|name| format!("{} 0 R", add(format!("<< /Type /OCG /Name ({name}) >>").into_bytes()))).collect();
        let (all, from_top) = (layers.join(" "), layers.iter().rev().cloned().collect::<Vec<_>>().join(" "));
        root = format!(" /Version /1.5 /OCProperties << /OCGs [{all}] /D << /Order [{from_top}] /ON [{all}] >> >>");
        let apart = add(b"<< /Type /ExtGState /OP false /op false /OPM 0 >>".to_vec());
        let over = add(b"<< /Type /ExtGState /OP true /op true /OPM 0 >>".to_vec());
        let numbered: String = layers.iter().enumerate().map(|(i, layer)| format!(" /MC{i} {layer}")).collect();
        extra = format!(" /ExtGState << /op0 {apart} 0 R /op1 {over} 0 R >> /Properties <<{numbered} >>");
    }
    let mut pictures_used = String::new();
    // Puts the objects of kept vector artwork in, and gives the number of its form.
    let put_vector = |add: &mut dyn FnMut(Vec<u8>) -> usize, filled: &mut Vec<(usize, Vec<u8>)>, vector: &Vector| {
        let first = add(Vec::new());
        let (mut all, form) = vector.kept.numbered(first - 1);
        let rest = all.split_off(1);
        filled.push((first, all.remove(0)));
        for object in rest {
            add(object);
        }
        form
    };
    for (i, (_, art)) in arts.iter().enumerate() {
        let (art, vector) = match art {
            Art::WithVector(inner, vector) => (*inner, Some(*vector)),
            art => (art, None),
        };
        if layered {
            page += &format!("/OC /MC{i} BDC\nq\n/op0 gs\n");
        }
        let shapes_around = around.filter(|_| i + 1 == arts.len());
        // Logos that are each a group get a path of their own, so that they stay apart.
        let grouped = matches!(art, Art::Grouped(_));
        let around = shapes_around.filter(|_| !grouped).map(|shapes| clip(shapes, high));
        if let Some(around) = &around {
            page += &format!("q\n{around}");
        }
        match art {
            Art::Picture(sheet) => {
                page += &format!("q\n{wide:.6} 0 0 {high:.6} 0 0 cm\n/Im{i} Do\nQ\n");
                // The opacity gets its number first, as the inks refer to it.
                let opacity_at = add(Vec::new());
                let [inks, opacity] = pictures(sheet, opacity_at);
                let inks = add(inks);
                pictures_used += &format!(" /Im{i} {inks} 0 R");
                if let Some(vector) = &vector {
                    let form = put_vector(&mut add, &mut filled, vector);
                    pictures_used += &format!(" /Fv{i} {form} 0 R");
                    page += &vector.draw(&format!("Fv{i}"));
                }
                // Every picture of one artwork has the same.
                if let Some(profile) = sheet.profile.as_ref().filter(|_| spaces.is_empty()) {
                    let (name, channels) = colours(sheet);
                    let profile = add(stream(&format!("/N {channels}"), profile));
                    spaces += &format!(" /Default{name} [/ICCBased {profile} 0 R]");
                }
                filled.push((opacity_at, opacity));
            }
            Art::Grouped(group) => {
                if let Some(profile) = group.sheet.profile.as_ref().filter(|_| spaces.is_empty()) {
                    let (name, channels) = colours(group.sheet);
                    let profile = add(stream(&format!("/N {channels}"), profile));
                    spaces += &format!(" /Default{name} [/ICCBased {profile} 0 R]");
                }
                let own = if spaces.is_empty() { String::new() } else { format!(" /ColorSpace <<{spaces} >>") };
                let (mut forms, mut inside) = (String::new(), String::new());
                let shapes = vector.as_ref().map(|vector| (put_vector(&mut add, &mut filled, vector), vector));
                for (n, (piece, [x, y])) in group.pieces.iter().enumerate() {
                    let opacity_at = add(Vec::new());
                    let [inks, opacity] = pictures(piece, opacity_at);
                    let inks = add(inks);
                    filled.push((opacity_at, opacity));
                    let (left, bottom) = (points(*x), high - points(y + piece.height));
                    let (wide, tall) = (points(piece.width), points(piece.height));
                    // Its part of the path around the bleed.
                    let piece_box = [*x, *y, x + piece.width, y + piece.height];
                    let overlaps = |[l, t, r, b]: [usize; 4]| l < piece_box[2] && piece_box[0] < r && t < piece_box[3] && piece_box[1] < b;
                    let own_path: Vec<Shape> = shapes_around
                        .into_iter()
                        .flatten()
                        .filter(|shape| crate::vector::bounds(std::iter::once(*shape)).is_some_and(overlaps))
                        .cloned()
                        .collect();
                    let own_path = if own_path.is_empty() { String::new() } else { clip(&own_path, high) };
                    // A box around it as well, which programs such as Illustrator keep as a group.
                    let mut content = format!(
                        "q\n{own_path}q\n{left:.6} {bottom:.6} {wide:.6} {tall:.6} re W n\n{wide:.6} 0 0 {tall:.6} {left:.6} {bottom:.6} cm\n/Im0 Do\nQ\n"
                    );
                    let mut kept = String::new();
                    if let Some((form, vector)) = &shapes {
                        content += &format!("q\n{left:.6} {bottom:.6} {wide:.6} {tall:.6} re W n\n{}Q\n", vector.draw("Fv"));
                        kept = format!(" /Fv {form} 0 R");
                    }
                    content += "Q\n";
                    let head = format!(
                        "/Type /XObject /Subtype /Form /BBox [{left:.6} {bottom:.6} {:.6} {:.6}] /Resources << /XObject << /Im0 {inks} 0 R{kept} >>{own} >>",
                        left + wide,
                        bottom + tall
                    );
                    let form = add(stream(&head, content.as_bytes()));
                    forms += &format!(" /L{n} {form} 0 R");
                    inside += &format!("/L{n} Do\n");
                }
                let content = format!("q\n0 0 {wide:.6} {high:.6} re W n\n{inside}Q\n");
                let head = format!("/Type /XObject /Subtype /Form /BBox [0 0 {wide:.6} {high:.6}] /Resources << /XObject <<{forms} >>{own} >>");
                let all = add(stream(&head, content.as_bytes()));
                pictures_used += &format!(" /Im{i} {all} 0 R");
                page += &format!("q\n/Im{i} Do\nQ\n");
            }
            Art::Vector(drawing) => {
                for layer in &drawing.layers {
                    let ink = layer.ink.map(|v| format!("{:.4}", f64::from(v) / 255.0)).join(" ");
                    page += &format!("{ink} k\n{}f*\n", path(&layer.shapes, high));
                }
            }
            Art::WithVector(..) => {}
        }
        if around.is_some() {
            page += "Q\n";
        }
        if layered {
            page += "Q\nEMC\n";
        }
    }
    if let Some((mask, line_up)) = mask {
        let tint = add(spot_tint().into_bytes());
        spaces += &format!(" /{SPOT} [/Separation /{SPOT} /DeviceCMYK {tint} 0 R]");
        let [frame, path, dots] = [frame(line_up, wide, high), path(mask, high), dots(line_up, wide, high)];
        let i = arts.len();
        let shapes = match &mask_vector {
            // The artwork itself, in the spot colour.
            Some(vector) => {
                let form = put_vector(&mut add, &mut filled, vector);
                pictures_used += &format!(" /Fm {form} 0 R");
                let rest = self::path(&vector.outside(mask), high) + &dots;
                let rest = if rest.is_empty() { String::new() } else { format!("{rest}f*\n") };
                format!("{}{rest}", vector.draw("Fm"))
            }
            None => format!("{path}{dots}f*\n"),
        };
        page += &format!("/OC /MC{i} BDC\nq\n{frame}/op1 gs\n/{SPOT} cs 1.000000 scn\n{shapes}Q\nEMC\n");
    }
    if !pictures_used.is_empty() {
        extra += &format!(" /XObject <<{pictures_used} >>");
    }
    for (at, object) in filled {
        objects[at - 1] = object;
    }
    let fixed = [
        format!("<< /Type /Catalog /Pages 2 0 R{root} >>"),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {wide:.6} {high:.6}] /Resources 5 0 R /Contents 4 0 R >>"),
        String::new(),
        format!("<< /ColorSpace <<{spaces} >>{extra} >>"),
        "null".into(),
        format!("<< /Producer {signature} >>"),
    ];
    for (object, fixed) in objects.iter_mut().zip(fixed) {
        *object = fixed.into_bytes();
    }
    objects[3] = zipped(&page)?;
    save_objects(&objects, signature, to)
}

/// Leaves out everything outside of these shapes.
fn clip(shapes: &[Shape], high: f64) -> String {
    path(shapes, high) + "W* n\n"
}

/// The way the pen goes around shapes on a page of this height.
fn path(shapes: &[Shape], high: f64) -> String {
    use std::fmt::Write as _;
    let mut page = String::new();
    // Writing to text in memory always works.
    let mut add = |points: &[Point], what: &str| {
        for [x, y] in points {
            let _ = write!(page, "{:.4} {:.4} ", x * 72.0 / DPI, high - y * 72.0 / DPI);
        }
        page.push_str(what);
    };
    for shape in shapes {
        add(&[shape.start], "m\n");
        for segment in &shape.segments {
            match *segment {
                Segment::Line(to) => add(&[to], "l\n"),
                Segment::Curve(a, b, to) => add(&[a, b, to], "c\n"),
            }
        }
        add(&[], "h\n");
    }
    page
}

/// Width of the dots in the corners, in points: 0.05 mm.
const DOT: f64 = 0.14;

/// A tiny square in the top left and the bottom right corner, to go with the path of a
/// mask. Together they make it exactly as large as the page.
fn dots(line_up: LineUp, wide: f64, high: f64) -> String {
    if !line_up.dots {
        return String::new();
    }
    let square = |left: f64, right: f64, bottom: f64, top: f64| {
        format!("{left:.6} {bottom:.6} m\n{right:.6} {bottom:.6} l\n{right:.6} {top:.6} l\n{left:.6} {top:.6} l\nh\n")
    };
    square(0.0, DOT, high - DOT, high) + &square(wide - DOT, wide, 0.0, DOT)
}

/// What comes before a mask to put it in a frame of the size of the page, as a clipping
/// path. Nothing of the mask is outside that.
fn frame(line_up: LineUp, wide: f64, high: f64) -> String {
    if line_up.frame { format!("0 0 {wide:.6} {high:.6} re\nW n\n") } else { String::new() }
}

/// Puts the parts of a PDF together and saves it. The first part is the root
/// and the seventh says who made it.
fn write_objects(objects: &[Vec<u8>], signature: &str, file: &mut impl Write) -> std::io::Result<()> {
    let head = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n";
    file.write_all(head)?;
    let mut at = head.len();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(at);
        let (before, after) = (format!("{} 0 obj\n", i + 1), b"\nendobj\n");
        file.write_all(before.as_bytes())?;
        file.write_all(object)?;
        file.write_all(after)?;
        at += before.len() + object.len() + after.len();
    }
    let count = objects.len() + 1;
    write!(file, "xref\n0 {count}\n0000000000 65535 f \n")?;
    for offset in offsets {
        write!(file, "{offset:010} 00000 n \n")?;
    }
    write!(file, "trailer\n<< /Size {count} /Root 1 0 R /Info 7 0 R >>\n% {signature}\nstartxref\n{at}\n%%EOF\n")
}

fn save_objects(objects: &[Vec<u8>], signature: &str, to: &Path) -> std::io::Result<()> {
    // Never leave half a file under the real name.
    let mut temp = to.as_os_str().to_owned();
    temp.push(".saving");
    let save = || {
        let mut file = BufWriter::new(File::create(&temp)?);
        write_objects(objects, signature, &mut file)?;
        file.into_inner()?.sync_all()?;
        std::fs::rename(&temp, to)
    };
    let result = save();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// The spot colour the print machine looks for, and how it looks on screen.
const SPOT: &str = "IHT#20BLACK";
const SPOT_CMYK: &str = "0.301961 0.301961 0.301961 1.000000";

fn spot_tint() -> String {
    format!("<< /FunctionType 2 /Domain [0 1] /Range [0 1 0 1 0 1 0 1] /C0 [0 0 0 0] /C1 [{SPOT_CMYK}] /N 1 >>")
}

/// Saves the mask the way the print machine wants it: only a path, filled with
/// the spot colour.
pub fn save_mask(
    shapes: &[Shape],
    line_up: LineUp,
    (width, height): (usize, usize),
    vector: Option<Vector>,
    to: &Path,
) -> std::io::Result<()> {
    let (wide, high) = (points(width), points(height));
    let dots = dots(line_up, wide, high);
    // The artwork itself in the spot colour, or the path that was traced around it.
    let kept = vector.as_ref().map(|vector| vector.kept.numbered(10));
    let page = match &vector {
        Some(vector) => {
            let rest = path(&vector.outside(shapes), high) + &dots;
            vector.draw("Fm") + &if rest.is_empty() { String::new() } else { format!("{rest}f*\n") }
        }
        None => format!("{}{dots}f*\n", path(shapes, high)),
    };
    let page = format!("/op0 gs\n/{SPOT} cs 1.000000 scn\n{page}");
    let page = match line_up.frame {
        true => format!("q\n{}{page}Q\n", frame(line_up, wide, high)),
        false => page,
    };
    let page = zipped(&format!("/Layer /MC0 BDC\n{page}EMC\n"))?;
    // For programs that ask for the size of what is on the page.
    let boxes = match line_up.frame {
        true => ["CropBox", "TrimBox", "ArtBox"].map(|name| format!("/{name} [0 0 {wide:.6} {high:.6}] ")).concat(),
        false => String::new(),
    };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {wide:.6} {high:.6}] {boxes}\
             /Resources 4 0 R /Contents 5 0 R >>"
        ),
        format!(
            "<< /ColorSpace << /{SPOT} 6 0 R >> /ExtGState << /op0 9 0 R >> \
             /Properties << /MC0 10 0 R >>{} >>",
            kept.as_ref().map_or(String::new(), |(_, form)| format!(" /XObject << /Fm {form} 0 R >>"))
        ),
        String::new(),
        format!("[/Separation /{SPOT} /DeviceCMYK 8 0 R]"),
        format!("<< /Producer {SIGNATURE} >>"),
        spot_tint(),
        "<< /Type /ExtGState /OP false /op false /OPM 0 >>".into(),
        "<< /Title (Layer 1) /Visible true /Printed true /Preview true /Editable true \
         /Dimmed false /Color [0 0 0] >>"
            .into(),
    ];
    let mut objects = objects.map(String::into_bytes).to_vec();
    objects[4] = page;
    objects.extend(kept.map(|(all, _)| all).unwrap_or_default());
    save_objects(&objects, SIGNATURE, to)
}

/// Zlib data, made in pieces on all processor cores.
fn compress<const N: usize>(sheet: &Sheet, pick: impl Fn(&Pixel) -> [u8; N] + Sync) -> Vec<u8> {
    const ROWS: usize = 64;
    let pieces = sheet.height.div_ceil(ROWS);
    let one = |raw: &mut Vec<u8>, (i, pixels): (usize, &[Pixel])| {
        raw.clear();
        raw.resize(pixels.len() * N, 0);
        for (row, out) in pixels.chunks(sheet.width).zip(raw.chunks_exact_mut(sheet.width * N)) {
            // Store differences to the pixel on the left, which pack better.
            let mut last = [0; N];
            for (pixel, out) in row.iter().zip(out.as_chunks_mut::<N>().0) {
                let now = pick(pixel);
                *out = std::array::from_fn(|i| now[i].wrapping_sub(last[i]));
                last = now;
            }
        }
        (deflate(raw, i + 1 == pieces), simd_adler32::adler32(&&raw[..]), raw.len())
    };
    let done: Vec<(Vec<u8>, u32, usize)> =
        sheet.pixels.par_chunks(ROWS * sheet.width).enumerate().map_init(Vec::new, one).collect();

    let mut out = Vec::with_capacity(done.iter().map(|(piece, ..)| piece.len()).sum::<usize>() + 6);
    out.extend([0x78, 0x9C]);
    let mut check = 1;
    for (piece, part, length) in done {
        out.extend(piece);
        check = join_checks(check, part, length);
    }
    out.extend(check.to_be_bytes());
    out
}

fn deflate(raw: &[u8], last: bool) -> Vec<u8> {
    let mut packer = Compress::new(Compression::new(3), false);
    let mut out = Vec::with_capacity(raw.len() / 2 + 1024);
    let finish = if last { FlushCompress::Finish } else { FlushCompress::Sync };
    loop {
        let at = packer.total_in() as usize;
        let status = packer.compress_vec(&raw[at..], &mut out, finish).expect("the settings are valid");
        let all_read = packer.total_in() as usize == raw.len();
        // Spare room left over means everything has been written out.
        if status == Status::StreamEnd || (!last && all_read && out.len() < out.capacity()) {
            return out;
        }
        out.reserve(raw.len() / 4 + 1024);
    }
}

/// The checksum of two pieces put together, from the checksum of each.
fn join_checks(a: u32, b: u32, b_length: usize) -> u32 {
    const BASE: u64 = 65521;
    let (a1, a2) = (u64::from(a & 0xFFFF), u64::from(a >> 16));
    let (b1, b2) = (u64::from(b & 0xFFFF), u64::from(b >> 16));
    let length = b_length as u64 % BASE;
    let low = (a1 + b1 + BASE - 1) % BASE;
    let high = (a2 + b2 + length * (a1 + BASE - 1)) % BASE;
    ((high << 16) | low) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::read_sheet;

    #[test]
    fn a_mask_can_reach_the_corners_of_the_page() {
        let shape = Shape { start: [100.0, 100.0], segments: vec![Segment::Line([200.0, 100.0]), Segment::Line([200.0, 200.0])] };
        let file = std::env::temp_dir().join(format!("bleed-maker-mask-{}.pdf", std::process::id()));
        // Every corner of every path, on a page of 144 x 72 points.
        let made = |dots, frame| {
            save_mask(std::slice::from_ref(&shape), LineUp { dots, frame, only_marked: false }, (600, 300), None, &file).unwrap();
            let pdf = std::fs::read(&file).unwrap();
            let start = pdf.windows(14).position(|w| w == b"/FlateDecode /").expect("a page") + 14;
            let start = start + pdf[start..].windows(7).position(|w| w == b"stream\n").unwrap() + 7;
            let mut page = String::new();
            std::io::Read::read_to_string(&mut flate2::read::ZlibDecoder::new(&pdf[start..]), &mut page).unwrap();
            (page, String::from_utf8_lossy(&pdf[..start]).into_owned())
        };
        let reach = |page: &str| {
            let numbers = |line: &str| line.split(' ').filter_map(|v| v.parse::<f64>().ok()).collect::<Vec<_>>();
            let places = page.lines().filter(|l| l.ends_with(" m") || l.ends_with(" l")).map(numbers);
            places.fold([f64::MAX, f64::MAX, 0.0, 0.0], |r, p| [r[0].min(p[0]), r[1].min(p[1]), r[2].max(p[0]), r[3].max(p[1])])
        };
        let (plain, _) = made(false, false);
        assert_eq!(reach(&plain), [24.0, 24.0, 48.0, 48.0]);
        assert!(!plain.contains("W n"));
        let (dots, _) = made(true, false);
        assert_eq!(reach(&dots), [0.0, 0.0, 144.0, 72.0]);
        // All in one path, and nothing else is different.
        assert!(dots.matches("f*").count() == 1 && dots.starts_with(plain.split("f*").next().unwrap()));
        let (frame, head) = made(false, true);
        assert_eq!(reach(&frame), reach(&plain));
        assert!(frame.contains("q\n0 0 144.000000 72.000000 re\nW n\n") && frame.contains("Q\n") && head.contains("/ArtBox [0 0 144"));
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn a_saved_sheet_reads_back_exactly() {
        for rgb in [false, true] {
            let mut sheet = Sheet::new(301, 200);
            for (i, p) in sheet.pixels.iter_mut().enumerate() {
                let v = (i * 7919 % 251) as u8;
                *p = if i % 3 == 0 { [0; 5] } else { [v, 255 - v, v / 2, if rgb { 0 } else { 9 }, 255] };
            }
            (sheet.rgb, sheet.profile) = (rgb, Some(vec![1, 2, 3]));
            let file = std::env::temp_dir().join(format!("bleed-maker-{rgb}-{}.pdf", std::process::id()));
            save_pdf(&sheet, &file).unwrap();
            let back = read_sheet(&file, true).unwrap();
            assert_eq!((back.width, back.height, back.rgb, &back.profile), (301, 200, rgb, &sheet.profile));
            assert!(back.pixels == sheet.pixels);
            // Unless inks are wanted.
            let inks = read_sheet(&file, false).unwrap();
            assert!(!inks.rgb && (inks.pixels == sheet.pixels) != rgb);
            std::fs::remove_file(&file).unwrap();
        }
    }

    #[test]
    fn each_logo_can_be_a_group_of_its_own() {
        let mut sheet = Sheet::new(400, 300);
        for (i, p) in sheet.pixels.iter_mut().enumerate() {
            let (x, y) = (i % 400, i / 400);
            if (20..150).contains(&x) && (30..200).contains(&y) || (220..380).contains(&x) && (100..280).contains(&y) {
                *p = [(x % 251) as u8, (y % 241) as u8, 40, 10, 255];
            }
        }
        sheet.profile = Some(vec![1, 2, 3]);
        let pieces = crate::worker::pieces_of(&sheet);
        assert_eq!(pieces.len(), 2);
        let pieces: Vec<_> = pieces.into_iter().map(crate::worker::Piece::one).collect();
        let group = Group { sheet: &sheet, pieces: crate::worker::grouped(&sheet, &pieces, [0, 0]) };
        let file = std::env::temp_dir().join(format!("bleed-maker-grouped-{}.pdf", std::process::id()));
        for together in [false, true] {
            match together {
                false => save_art(Art::Grouped(&group), None, &file).unwrap(),
                true => save_together(&[("Artwork", Art::Grouped(&group))], None, Some((&[], LineUp::NOTHING)), None, &file).unwrap(),
            }
            let back = read_sheet(&file, false).unwrap();
            assert_eq!((back.width, back.height, &back.profile), (400, 300, &sheet.profile));
            assert!(back.pixels == sheet.pixels);
            // One group for all of them, and one for each.
            let bytes = std::fs::read(&file).unwrap();
            assert_eq!(String::from_utf8_lossy(&bytes).matches("/Subtype /Form").count(), 3);
        }

        // With a path around the bleed, each logo has its own part of it inside its group,
        // so that the groups can still be moved apart.
        let around_one = |[l, t, r, b]: [f64; 4]| Shape { start: [l, t], segments: [[r, t], [r, b], [l, b]].map(Segment::Line).to_vec() };
        let around = [around_one([15.0, 25.0, 155.0, 205.0]), around_one([215.0, 95.0, 385.0, 285.0])];
        save_art(Art::Grouped(&group), Some(&around), &file).unwrap();
        let back = read_sheet(&file, false).unwrap();
        assert!(back.pixels == sheet.pixels);
        let doc = lopdf::Document::load(&file).unwrap();
        let page = doc.get_pages().into_values().next().unwrap();
        let content = String::from_utf8(doc.get_page_content(page)).unwrap();
        assert!(!content.contains("W* n"), "{content}");
        let forms: Vec<String> = doc
            .objects
            .values()
            .filter_map(|o| o.as_stream().ok())
            .filter(|s| s.dict.get(b"BBox").is_ok())
            .map(|s| String::from_utf8_lossy(&s.decompressed_content().unwrap_or_else(|_| s.content.clone())).into_owned())
            .collect();
        assert_eq!(forms.iter().filter(|form| form.matches("W* n").count() == 1).count(), 2, "{forms:?}");
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn a_path_goes_around_the_artwork() {
        // Everything is filled, but the path only goes around a part of it.
        let mut sheet = Sheet::new(300, 200);
        sheet.pixels.fill([0, 250, 0, 0, 255]);
        let corner = [100.0, 50.0];
        let sides = [[200.0, 50.0], [200.0, 150.0], [100.0, 150.0]].map(Segment::Line).to_vec();
        let around = [Shape { start: corner, segments: sides }];
        let file = std::env::temp_dir().join(format!("bleed-maker-around-{}.pdf", std::process::id()));
        for layers in [false, true] {
            let mask = layers.then_some((&around[..], LineUp::NOTHING));
            match layers {
                false => save_art(Art::Picture(&sheet), Some(&around), &file).unwrap(),
                true => save_together(&[("Artwork", Art::Picture(&sheet))], Some(&around), mask, None, &file).unwrap(),
            }
            let back = read_sheet(&file, false).unwrap();
            let filled = |x: usize, y: usize| back.pixels[y * 300 + x][4];
            assert_eq!([filled(90, 100), filled(110, 100), filled(190, 140), filled(150, 160)], [0, 255, 255, 0]);
            assert!(crate::worker::is_ours(&file));
        }
        // What is saved as artwork can be opened again, at its own size.
        save_artwork(&sheet, 600.0, &file).unwrap();
        assert!(!crate::worker::is_ours(&file));
        let back = read_sheet(&file, false).unwrap();
        assert_eq!((back.width, back.height, back.pixels[50 * 150 + 75]), (150, 100, [0, 250, 0, 0, 255]));
        std::fs::remove_file(&file).unwrap();
    }
}
