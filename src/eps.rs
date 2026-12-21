//! EPS files from Illustrator, read as a PDF page.
//!
//! Illustrator writes the drawing in an EPS with a few short names for the plain
//! PostScript commands, such as `mo` for moveto and `f` for fill, which it defines at the
//! start of the file. Those are the same as the commands of a PDF page, so the drawing is
//! turned into one. Anything else, such as pictures or gradients, can't be read.

use std::{collections::HashMap, io::Write, path::Path};

use lopdf::{Dictionary, Document, Object, Stream, dictionary};

use crate::{read::unsupported, type1};

pub fn is_eps(file: &Path) -> bool {
    file.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("eps") || kind.eq_ignore_ascii_case("epsf"))
}

/// Whether these bytes are PostScript, as old Illustrator files are too.
pub fn is_postscript(bytes: &[u8]) -> bool {
    postscript(bytes).is_some()
}

/// The page of an EPS file, or of an Illustrator file that is too old to have a PDF in it.
pub fn open(file: &Path) -> Result<Document, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("Can't read this file ({e})"))?;
    to_pdf(&bytes)
}

pub fn to_pdf(bytes: &[u8]) -> Result<Document, String> {
    let text = postscript(bytes).ok_or("This isn't an EPS file")?;
    let text = String::from_utf8_lossy(text);
    if !text.lines().take(40).any(|line| line.starts_with("%%Creator:") && line.contains("Illustrator")) {
        return Err("Only EPS files from Illustrator can be read. Open it in Illustrator or \
                    Photoshop, save it as a PDF, and use that file instead"
            .into());
    }
    let edges = bounds(&text).ok_or("This EPS file has no page size")?;
    let start = text.find("%%EndPageSetup").ok_or("Can't read this EPS file (no drawing in it)")?;
    let end = ["%%PageTrailer", "%%Trailer", "%AI9_PrivateDataBegin"].iter().filter_map(|mark| text[start..].find(mark)).min();
    let body = &text[start..start + end.ok_or("Can't read this EPS file (it is cut short)")?];
    let (body, fonts) = take_fonts(&without_injections(body));
    // The preview covers the whole-point edges of the drawing.
    let whole = whole_bounds(&text).unwrap_or(edges);
    let mut preview = Preview { bytes: preview_bytes(bytes), read: None, edges: whole };
    let (content, pictures) = translate(&body, &fonts, &mut preview)?;

    let mut doc = Document::with_version("1.4");
    let pages = doc.new_object_id();
    let contents = doc.add_object(Stream::new(dictionary! {}, content));
    let mut objects = Dictionary::new();
    for (number, picture) in pictures.into_iter().enumerate() {
        let squeezed = |data: &[u8]| {
            let mut out = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            let _ = out.write_all(data);
            out.finish().unwrap_or_default()
        };
        let mut about = dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => picture.width as i64, "Height" => picture.height as i64,
            "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "FlateDecode",
        };
        if let Some(solid) = &picture.solid {
            let mask = dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => picture.width as i64, "Height" => picture.height as i64,
                "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8, "Filter" => "FlateDecode",
            };
            about.set("SMask", doc.add_object(Stream::new(mask, squeezed(solid))));
        }
        let id = doc.add_object(Stream::new(about, squeezed(&picture.colour)));
        objects.set(format!("Preview{number}"), id);
    }
    let edges: Vec<Object> = edges.iter().map(|&v| Object::Real(v)).collect();
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => edges, "Contents" => contents,
        "Resources" => dictionary! { "XObject" => objects },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
    Ok(doc)
}

/// The PostScript of the file. An EPS made on Windows starts with a header, which says
/// where the PostScript is and where a small picture of it is.
fn postscript(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.starts_with(&[0xC5, 0xD0, 0xD3, 0xC6]) {
        let number = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize);
        let (at, length) = (number(4)?, number(8)?);
        return bytes.get(at..at.checked_add(length)?).filter(|ps| ps.starts_with(b"%!PS"));
    }
    bytes.starts_with(b"%!PS").then_some(bytes)
}

/// The edges of the drawing, as precisely as the file has them.
fn bounds(text: &str) -> Option<[f64; 4]> {
    let find = |key: &str| {
        let line = text.lines().take(200).find(|line| line.starts_with(key))?;
        let values: Vec<f64> = line[key.len()..].split_whitespace().filter_map(|v| v.parse().ok()).collect();
        <[f64; 4]>::try_from(values).ok().filter(|[a, b, c, d]| c > a && d > b)
    };
    find("%%HiResBoundingBox:").or_else(|| find("%%BoundingBox:"))
}

/// The edges in whole points, which the preview picture covers.
fn whole_bounds(text: &str) -> Option<[f64; 4]> {
    let line = text.lines().take(200).find(|line| line.starts_with("%%BoundingBox:"))?;
    let values: Vec<f64> = line[14..].split_whitespace().filter_map(|v| v.parse().ok()).collect();
    <[f64; 4]>::try_from(values).ok().filter(|[a, b, c, d]| c > a && d > b)
}

/// Without the parts Illustrator puts in for other programs, like the file's details.
fn without_injections(body: &str) -> String {
    let mut kept = String::with_capacity(body.len());
    let mut inside = false;
    for line in body.lines() {
        if line.starts_with("%ADOBeginClientInjection") {
            inside = true;
        } else if line.starts_with("%ADOEndClientInjection") {
            inside = false;
        } else if !inside {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept
}

#[derive(Clone, Debug)]
enum Value {
    Number(f64),
    List(Vec<Value>),
    Name(String),
    Text(Vec<u8>),
    /// A font, as `findfont` finds it.
    Font(String),
    Other,
}

/// The drawing as the commands of a PDF page, with the pictures it needs.
fn translate(body: &str, fonts: &Fonts, preview: &mut Preview) -> Result<(Vec<u8>, Vec<Picture>), String> {
    let mut page = Page { out: String::new(), ctm: IDENTITY, saved: Vec::new(), at: (0.0, 0.0), font: None, pictures: Vec::new() };
    let mut names = Names::default();
    let mut spots: HashMap<String, [f64; 4]> = HashMap::new();
    let mut spot: Option<[f64; 4]> = None;
    let mut stack: Vec<Value> = Vec::new();
    let mut lists: Vec<Vec<Value>> = Vec::new();
    let damaged = |what: &str| format!("Can't read this EPS file (damaged \"{what}\" command)");
    let mut words = Words { text: body.as_bytes(), at: 0 };
    while let Some(word) = words.next() {
        let value = match word {
            Word::Number(v) => Value::Number(v),
            Word::Name(name) => Value::Name(name.to_owned()),
            Word::Text(text) => Value::Text(text),
            Word::Procedure => Value::Other,
            Word::Command("[") => {
                lists.push(std::mem::take(&mut stack));
                continue;
            }
            Word::Command("]") => {
                let list = std::mem::replace(&mut stack, lists.pop().ok_or_else(|| damaged("]"))?);
                Value::List(list)
            }
            // The name of a font, written without a slash.
            Word::Command(command) if names.is_font(command) => Value::Name(command.to_owned()),
            Word::Command(command) => {
                let mut numbers = |count: usize| -> Result<Vec<f64>, String> {
                    let from = stack.len().checked_sub(count).ok_or_else(|| damaged(command))?;
                    stack
                        .drain(from..)
                        .map(|v| match v {
                            Value::Number(v) => Ok(v),
                            _ => Err(damaged(command)),
                        })
                        .collect()
                };
                match command {
                    "mo" | "moveto" => {
                        let at = numbers(2)?;
                        page.at = (at[0], at[1]);
                        page.put(&at, "m");
                    }
                    "li" | "lineto" => page.put(&numbers(2)?, "l"),
                    "cv" | "curveto" => page.put(&numbers(6)?, "c"),
                    "cp" | "closepath" => page.put(&[], "h"),
                    "np" | "newpath" => {}
                    "f" | "fill" => page.put(&[], "f"),
                    "ef" | "eofill" => page.put(&[], "f*"),
                    "@" | "stroke" => page.put(&[], "S"),
                    "clp" => page.put(&[], "W n"),
                    "eclp" => page.put(&[], "W* n"),
                    "gsave" | "pgsv" => page.save(),
                    "grestore" | "pgrs" => page.restore(),
                    "cmyk" | "setcmykcolor" => {
                        let ink = numbers(4)?;
                        page.put(&ink, "k");
                        page.put(&ink, "K");
                    }
                    "gry" | "setgray" => {
                        let gray = numbers(1)?;
                        page.put(&gray, "g");
                        page.put(&gray, "G");
                    }
                    "rgb" | "setrgbcolor" => {
                        let colour = numbers(3)?;
                        page.put(&colour, "rg");
                        page.put(&colour, "RG");
                    }
                    "lw" | "setlinewidth" => page.put(&numbers(1)?, "w"),
                    "lc" | "setlinecap" => page.put(&numbers(1)?, "J"),
                    "lj" | "setlinejoin" => page.put(&numbers(1)?, "j"),
                    "ml" | "setmiterlimit" => page.put(&numbers(1)?, "M"),
                    "scale" => {
                        let [x, y] = numbers(2)?[..] else { return Err(damaged(command)) };
                        page.transform([x, 0.0, 0.0, y, 0.0, 0.0]);
                    }
                    "translate" => {
                        let [x, y] = numbers(2)?[..] else { return Err(damaged(command)) };
                        page.transform([1.0, 0.0, 0.0, 1.0, x, y]);
                    }
                    "ct" | "concat" => {
                        let Some(Value::List(list)) = stack.pop() else { return Err(damaged(command)) };
                        let matrix = numbers_of(&list).ok_or_else(|| damaged(command))?;
                        page.transform(matrix);
                    }
                    // Overprinting, and how lines are fitted to the pixels of a screen.
                    "sop" | "sadj" => drop(stack.pop()),
                    // The kind of colour that is used, which is always written out as well.
                    "add_res" => {
                        // A spot colour, with the process colour it is printed as.
                        if let [.., Value::Name(key), Value::Text(about), Value::Name(kind)] = &stack[..]
                            && kind == "CSD"
                            && let Some(ink) = components(about)
                        {
                            spots.insert(key.clone(), ink);
                        }
                        stack.truncate(stack.len().saturating_sub(3));
                    }
                    "get_res" => {
                        let (_, key) = (stack.pop(), stack.pop());
                        stack.push(key.unwrap_or(Value::Other));
                    }
                    "sepcs" => {
                        let key = stack.pop();
                        let _ = stack.pop();
                        spot = match key {
                            Some(Value::Name(key)) => spots.get(&key).copied(),
                            _ => None,
                        };
                    }
                    "sep" => {
                        let tint = numbers(1)?[0];
                        let ink = spot.ok_or_else(|| unsupported("a spot colour without its process colour"))?.map(|v| v * tint);
                        page.put(&ink, "k");
                        page.put(&ink, "K");
                    }
                    "dsh" | "setdash" => {
                        let phase = numbers(1)?;
                        let Some(Value::List(list)) = stack.pop() else { return Err(damaged(command)) };
                        let dashes: Vec<String> =
                            list.iter().filter_map(|v| if let Value::Number(v) = v { Some(v.to_string()) } else { None }).collect();
                        page.out.push_str(&format!("[{}] {} d\n", dashes.join(" "), phase[0]));
                    }
                    // Fonts: `/F+Name /Name findfont ct_VMDictPut` gives a font a second name,
                    // `/F+Name*1 [letters] F+Name nf` puts its letters in another order, and
                    // `F+Name*1 [size] msf` chooses it at a size.
                    "findfont" => match stack.pop() {
                        Some(Value::Name(name)) => stack.push(Value::Font(name)),
                        _ => return Err(damaged(command)),
                    },
                    "ct_VMDictPut" => {
                        if let (Some(Value::Font(font)), Some(Value::Name(alias))) = (stack.pop(), stack.pop()) {
                            names.alias.insert(alias, font);
                        }
                    }
                    "rp" => {
                        // `32{/.notdef}rp`: the same name a number of times.
                        let _ = stack.pop();
                        let Some(Value::Number(count)) = stack.pop() else { return Err(damaged(command)) };
                        let count = count.max(0.0) as usize;
                        stack.extend(std::iter::repeat_n(Value::Name(".notdef".into()), count.min(256)));
                    }
                    "nf" => {
                        let (Some(Value::Name(from)), Some(Value::List(order)), Some(Value::Name(name))) = (stack.pop(), stack.pop(), stack.pop())
                        else {
                            return Err(damaged(command));
                        };
                        let order = order.into_iter().map(|v| if let Value::Name(name) = v { name } else { ".notdef".into() }).collect();
                        let font = names.font_of(&from).to_owned();
                        names.ordered.insert(name, (font, order));
                    }
                    "msf" => {
                        let (Some(Value::List(size)), Some(Value::Name(name))) = (stack.pop(), stack.pop()) else {
                            return Err(damaged(command));
                        };
                        let size = numbers_of(&size).ok_or_else(|| damaged(command))?;
                        page.font = Some((name, size));
                    }
                    "sh" | "xsh" | "ysh" | "xysh" => {
                        let steps = match command {
                            "sh" => None,
                            _ => match stack.pop() {
                                Some(Value::List(list)) => Some(list.iter().filter_map(|v| if let Value::Number(v) = v { Some(*v) } else { None }).collect::<Vec<_>>()),
                                _ => return Err(damaged(command)),
                            },
                        };
                        let Some(Value::Text(text)) = stack.pop() else { return Err(damaged(command)) };
                        let steps: Option<Vec<(f64, f64)>> = steps.map(|steps| match command {
                            "xsh" => steps.iter().map(|&x| (x, 0.0)).collect(),
                            "ysh" => steps.iter().map(|&y| (0.0, y)).collect(),
                            _ => steps.chunks(2).map(|pair| (pair[0], pair.get(1).copied().unwrap_or(0.0))).collect(),
                        });
                        page.text(&text, steps.as_deref(), fonts, &names, preview)?;
                    }
                    "true" | "false" | "userdict" | "currentdict" => stack.push(Value::Other),
                    "pop" => drop(stack.pop()),
                    "copy" | "known" | "get" | "exec" | "ifelse" | "if" | "end" | "begin" | "eq" => {
                        // Only in the checks around details for other programs, which do nothing.
                        stack.clear();
                    }
                    _ => return Err(unsupported(&format!("something an EPS file can do that can't be read here (\"{command}\")"))),
                }
                continue;
            }
        };
        stack.push(value);
    }
    Ok((page.out.into_bytes(), page.pictures))
}

/// The process colour of a spot colour, from `/Components [ c m y k ]` in what describes it.
fn components(about: &[u8]) -> Option<[f64; 4]> {
    let about = String::from_utf8_lossy(about);
    let rest = &about[about.find("/Components")? + 11..];
    let inside = rest.trim_start().strip_prefix('[')?.split(']').next()?;
    let values: Vec<f64> = inside.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    values.try_into().ok()
}

fn numbers_of(list: &[Value]) -> Option<[f64; 6]> {
    let values: Vec<f64> = list.iter().filter_map(|v| if let Value::Number(v) = v { Some(*v) } else { None }).collect();
    values.try_into().ok()
}

type Matrix = [f64; 6];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `m` first, then `n`, as PDF and PostScript put matrices together.
fn then(m: Matrix, n: Matrix) -> Matrix {
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

fn apply(m: Matrix, (x, y): (f64, f64)) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

fn inverse(m: Matrix) -> Option<Matrix> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-12 {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(m[4] * a + m[5] * c), -(m[4] * b + m[5] * d)])
}

/// The names fonts get in the drawing.
#[derive(Default)]
struct Names {
    /// A second name for a font, such as `GGPDBO+Barlow` for `Barlow`.
    alias: HashMap<String, String>,
    /// A font with its letters in another order: the font, and the name of each letter.
    ordered: HashMap<String, (String, Vec<String>)>,
}

impl Names {
    fn is_font(&self, name: &str) -> bool {
        self.alias.contains_key(name) || self.ordered.contains_key(name)
    }

    fn font_of<'a>(&'a self, name: &'a str) -> &'a str {
        match self.ordered.get(name) {
            Some((font, _)) => font,
            None => self.alias.get(name).map_or(name, String::as_str),
        }
    }
}

/// The fonts in the file, by name.
type Fonts = HashMap<String, type1::Font>;

struct Page {
    out: String,
    /// Where the drawing is on the page, which text drawn from the preview needs.
    ctm: Matrix,
    saved: Vec<Matrix>,
    at: (f64, f64),
    font: Option<(String, Matrix)>,
    pictures: Vec<Picture>,
}

impl Page {
    fn put(&mut self, values: &[f64], op: &str) {
        for v in values {
            self.out.push_str(&format!("{v} "));
        }
        self.out.push_str(op);
        self.out.push('\n');
    }

    fn save(&mut self) {
        self.saved.push(self.ctm);
        self.put(&[], "q");
    }

    fn restore(&mut self) {
        self.ctm = self.saved.pop().unwrap_or(IDENTITY);
        self.put(&[], "Q");
    }

    fn transform(&mut self, m: Matrix) {
        self.ctm = then(m, self.ctm);
        self.put(&m, "cm");
    }

    /// Text, drawn as the shapes of its letters. When its font can't be read, it is taken
    /// from the small picture of the drawing that the file has, so it looks as it should.
    fn text(&mut self, text: &[u8], steps: Option<&[(f64, f64)]>, fonts: &Fonts, names: &Names, preview: &mut Preview) -> Result<(), String> {
        let Some((name, size)) = self.font.clone() else { return Err("Can't read this EPS file (text without a font)".into()) };
        let font = fonts.get(names.font_of(&name));
        let order = names.ordered.get(&name).map(|(_, order)| order);
        let letter_name = |code: u8| -> Option<&str> {
            match order {
                Some(order) => order.get(usize::from(code)).map(String::as_str),
                None => crate::font::ascii_name(code),
            }
        };
        let letters: Option<Vec<type1::Letter>> = font.and_then(|font| {
            text.iter()
                .map(|&code| match letter_name(code) {
                    Some(".notdef") | None => Some(type1::Letter { steps: Vec::new(), width: 0.0 }),
                    Some(name) if !font.has(name) && name == "space" => Some(type1::Letter { steps: Vec::new(), width: 250.0 }),
                    Some(name) => font.letter(name),
                })
                .collect()
        });
        let scale = font.map_or(0.001, |font| font.scale);
        let size_of = |(x, y): (f64, f64)| (size[0] * x + size[2] * y, size[1] * x + size[3] * y);
        let mut pen = self.at;
        let advance = |pen: &mut (f64, f64), at: usize, width: f64| match steps {
            Some(steps) => {
                let (dx, dy) = steps.get(at).copied().unwrap_or((0.0, 0.0));
                *pen = (pen.0 + dx, pen.1 + dy);
            }
            None => {
                let (dx, dy) = size_of((width * scale, 0.0));
                *pen = (pen.0 + dx, pen.1 + dy);
            }
        };
        let Some(letters) = letters else {
            // Where the text is: from below the line to the top of the capitals, with room
            // for wide letters, as their widths aren't known.
            let (side, _) = size_of((0.3, 0.0));
            let start = (pen.0 - side, pen.1);
            for at in 0..text.len() {
                advance(&mut pen, at, 900.0);
            }
            // Given steps end at the start of the last letter.
            let (last, _) = size_of((if steps.is_some() { 1.0 } else { 0.0 }, 0.0));
            let end = (pen.0 + side + last, pen.1);
            let (low, high) = (size_of((0.0, -0.25)), size_of((0.0, 0.95)));
            let corners = [start, end].into_iter().flat_map(|(x, y)| [(x + low.0, y + low.1), (x + high.0, y + high.1)]);
            let on_page: Vec<(f64, f64)> = corners.map(|p| apply(self.ctm, p)).collect();
            return self.draw_preview(&on_page, preview);
        };
        let mut drawn = false;
        for (at, letter) in letters.iter().enumerate() {
            let place = |(x, y): (f64, f64)| {
                let (dx, dy) = size_of((x * scale, y * scale));
                (pen.0 + dx, pen.1 + dy)
            };
            for step in &letter.steps {
                drawn = true;
                match *step {
                    type1::Step::Move(x, y) => {
                        let (x, y) = place((x, y));
                        self.put(&[x, y], "m");
                    }
                    type1::Step::Line(x, y) => {
                        let (x, y) = place((x, y));
                        self.put(&[x, y], "l");
                    }
                    type1::Step::Curve(x1, y1, x2, y2, x3, y3) => {
                        let ((x1, y1), (x2, y2), (x3, y3)) = (place((x1, y1)), place((x2, y2)), place((x3, y3)));
                        self.put(&[x1, y1, x2, y2, x3, y3], "c");
                    }
                    type1::Step::Close => self.put(&[], "h"),
                }
            }
            advance(&mut pen, at, letter.width);
        }
        if drawn {
            self.put(&[], "f");
        }
        Ok(())
    }

    /// The part of the preview inside these points on the page, put in its place.
    fn draw_preview(&mut self, corners: &[(f64, f64)], preview: &mut Preview) -> Result<(), String> {
        let missing = || "This EPS file has text in a font that can't be read here, and no preview of how it looks. Open it in \
                          Illustrator, turn the text into outlines (Type, Create Outlines), and save it again"
            .to_owned();
        let [left, bottom, right, top] = preview.edges;
        let Some(picture) = preview.picture() else { return Err(missing()) };
        let xs = corners.iter().map(|p| p.0);
        let ys = corners.iter().map(|p| p.1);
        let (x0, x1) = (xs.clone().fold(f64::MAX, f64::min).max(left), xs.fold(f64::MIN, f64::max).min(right));
        let (y0, y1) = (ys.clone().fold(f64::MAX, f64::min).max(bottom), ys.fold(f64::MIN, f64::max).min(top));
        if x1 <= x0 || y1 <= y0 {
            return Ok(());
        }
        let (w, h) = (picture.width as f64, picture.height as f64);
        let column = |x: f64| ((x - left) / (right - left) * w).clamp(0.0, w);
        let row = |y: f64| ((top - y) / (top - bottom) * h).clamp(0.0, h);
        let (c0, c1) = (column(x0).floor() as usize, column(x1).ceil() as usize);
        let (r0, r1) = (row(y1).floor() as usize, row(y0).ceil() as usize);
        if c1 <= c0 || r1 <= r0 {
            return Ok(());
        }
        let part = picture.part(c0, r0, c1, r1);
        // Back to the page, then the picture over the pixels it was cut from.
        let page_x = |c: usize| left + c as f64 / w * (right - left);
        let page_y = |r: usize| top - r as f64 / h * (top - bottom);
        let (px, py) = (page_x(c0), page_y(r1));
        let (pw, ph) = (page_x(c1) - px, page_y(r0) - py);
        let number = self.pictures.len();
        self.pictures.push(part);
        self.save();
        if let Some(back) = inverse(self.ctm) {
            self.put(&back, "cm");
        }
        self.put(&[pw, 0.0, 0.0, ph, px, py], "cm");
        self.out.push_str(&format!("/Preview{number} Do\n"));
        self.restore();
        Ok(())
    }
}

/// A part of the preview: red, green and blue, and how solid each pixel is.
struct Picture {
    width: usize,
    height: usize,
    colour: Vec<u8>,
    solid: Option<Vec<u8>>,
}

impl Picture {
    fn part(&self, c0: usize, r0: usize, c1: usize, r1: usize) -> Picture {
        let (width, height) = (c1 - c0, r1 - r0);
        let mut colour = Vec::with_capacity(width * height * 3);
        let mut solid = self.solid.as_ref().map(|_| Vec::with_capacity(width * height));
        for r in r0..r1 {
            let from = r * self.width + c0;
            colour.extend_from_slice(&self.colour[from * 3..(from + width) * 3]);
            if let (Some(all), Some(part)) = (&self.solid, &mut solid) {
                part.extend_from_slice(&all[from..from + width]);
            }
        }
        Picture { width, height, colour, solid }
    }
}

/// The small picture of the drawing that EPS files made on Windows have, read only when needed.
struct Preview<'b> {
    bytes: Option<&'b [u8]>,
    read: Option<Option<Picture>>,
    /// Where it is on the page: left, bottom, right, top.
    edges: [f64; 4],
}

impl Preview<'_> {
    fn picture(&mut self) -> Option<&Picture> {
        if self.read.is_none() {
            self.read = Some(self.bytes.and_then(read_tiff));
        }
        self.read.as_ref()?.as_ref()
    }
}

/// The preview's bytes, from the header of an EPS made on Windows.
fn preview_bytes(bytes: &[u8]) -> Option<&[u8]> {
    if !bytes.starts_with(&[0xC5, 0xD0, 0xD3, 0xC6]) {
        return None;
    }
    let number = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize);
    let (at, length) = (number(20)?, number(24)?);
    if length == 0 {
        return None;
    }
    bytes.get(at..at.checked_add(length)?)
}

/// Reads the preview, a TIFF that Illustrator writes without compression, often with a
/// list of 256 colours and how solid each pixel is.
fn read_tiff(bytes: &[u8]) -> Option<Picture> {
    let little = match bytes.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |at: usize| bytes.get(at..at + 2).map(|b| if little { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) });
    let u32_at = |at: usize| {
        bytes.get(at..at + 4).map(|b| if little { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) })
    };
    let first = u32_at(4)? as usize;
    let count = usize::from(u16_at(first)?);
    let mut tags: HashMap<u16, Vec<u32>> = HashMap::new();
    for entry in 0..count {
        let at = first + 2 + entry * 12;
        let (tag, kind, n) = (u16_at(at)?, u16_at(at + 2)?, u32_at(at + 4)? as usize);
        let size = match kind {
            3 => 2,
            4 => 4,
            1 | 2 | 7 => 1,
            _ => continue,
        };
        let inline = size * n <= 4;
        let from = if inline { at + 8 } else { u32_at(at + 8)? as usize };
        let values = (0..n.min(1 << 20))
            .map(|i| match size {
                2 => u16_at(from + i * 2).map(u32::from),
                4 => u32_at(from + i * 4),
                _ => bytes.get(from + i).map(|&b| u32::from(b)),
            })
            .collect::<Option<Vec<u32>>>()?;
        tags.insert(tag, values);
    }
    let one = |tag: u16| tags.get(&tag).and_then(|v| v.first().copied());
    let (width, height) = (one(256)? as usize, one(257)? as usize);
    if one(259).unwrap_or(1) != 1 || one(258).unwrap_or(1) != 8 || width == 0 || height == 0 {
        // Compressed or unusual previews: let the picture library try.
        let picture = image::load_from_memory_with_format(bytes, image::ImageFormat::Tiff).ok()?.into_rgba8();
        let (width, height) = (picture.width() as usize, picture.height() as usize);
        let colour = picture.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let solid = Some(picture.pixels().map(|p| p[3]).collect());
        return Some(Picture { width, height, colour, solid });
    }
    let samples = one(277).unwrap_or(1) as usize;
    let kind = one(262)?;
    let palette = tags.get(&320);
    let strips = tags.get(&273)?;
    let lengths = tags.get(&279)?;
    let mut data = Vec::with_capacity(width * height * samples);
    for (&at, &length) in strips.iter().zip(lengths) {
        data.extend_from_slice(bytes.get(at as usize..(at + length) as usize)?);
    }
    if data.len() < width * height * samples {
        return None;
    }
    let mut colour = Vec::with_capacity(width * height * 3);
    let mut solid = (samples == 2 || samples == 4).then(|| Vec::with_capacity(width * height));
    for pixel in data.chunks_exact(samples).take(width * height) {
        let rgb = match (kind, samples) {
            (3, _) => {
                let palette = palette?;
                let i = usize::from(pixel[0]);
                let n = palette.len() / 3;
                [palette.get(i)?, palette.get(n + i)?, palette.get(2 * n + i)?].map(|&v| (v >> 8) as u8)
            }
            (2, 3..) => [pixel[0], pixel[1], pixel[2]],
            (1, _) => [pixel[0]; 3],
            (0, _) => [255 - pixel[0]; 3],
            _ => return None,
        };
        colour.extend_from_slice(&rgb);
        if let Some(solid) = &mut solid {
            solid.push(pixel[samples - 1]);
        }
    }
    Some(Picture { width, height, colour, solid })
}

/// Takes out the fonts, which are kept to draw text with, and gives the rest of the drawing.
fn take_fonts(body: &str) -> (String, Fonts) {
    let mut fonts = Fonts::new();
    let mut kept = String::with_capacity(body.len());
    let mut inside: Option<(String, String)> = None;
    for line in body.lines() {
        if let Some(head) = line.strip_prefix("%ADOBeginSubsetFont:") {
            let name = head.split_whitespace().next().unwrap_or("").to_owned();
            inside = Some((name, String::new()));
        } else if line.starts_with("%ADOEndSubsetFont") {
            if let Some((name, text)) = inside.take() {
                fonts.entry(name).or_default().add(&text);
            }
        } else if let Some((_, text)) = &mut inside {
            text.push_str(line);
            text.push('\n');
        } else {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    (kept, fonts)
}

enum Word<'t> {
    Number(f64),
    Name(&'t str),
    Text(Vec<u8>),
    Procedure,
    Command(&'t str),
}

struct Words<'t> {
    text: &'t [u8],
    at: usize,
}

impl<'t> Words<'t> {
    fn next(&mut self) -> Option<Word<'t>> {
        let text = self.text;
        loop {
            match *text.get(self.at)? {
                b'%' => {
                    while self.at < text.len() && !matches!(text[self.at], b'\n' | b'\r') {
                        self.at += 1;
                    }
                }
                b if b.is_ascii_whitespace() => self.at += 1,
                _ => break,
            }
        }
        let start = self.at;
        match text[start] {
            b'[' | b']' => {
                self.at += 1;
                return Some(Word::Command(if text[start] == b'[' { "[" } else { "]" }));
            }
            b'(' => return Some(Word::Text(self.string())),
            b'<' if text.get(start + 1) == Some(&b'<') => {
                // A dictionary, kept as it is written.
                let end = text[start..].windows(2).position(|pair| pair == b">>").map_or(text.len(), |at| start + at + 2);
                self.at = end;
                return Some(Word::Text(text[start..end].to_vec()));
            }
            b'<' => {
                let from = self.at + 1;
                while self.at < text.len() && text[self.at] != b'>' {
                    self.at += 1;
                }
                let digits: Vec<u8> = text[from..self.at].iter().copied().filter(u8::is_ascii_hexdigit).collect();
                self.at = (self.at + 1).min(text.len());
                while self.at < text.len() && text[self.at] == b'>' {
                    self.at += 1;
                }
                let value = |d: u8| (d as char).to_digit(16).unwrap_or(0) as u8;
                return Some(Word::Text(digits.chunks(2).map(|p| value(p[0]) * 16 + p.get(1).map_or(0, |&d| value(d))).collect()));
            }
            b'{' => {
                let mut depth = 0;
                while self.at < text.len() {
                    match text[self.at] {
                        b'{' => depth += 1,
                        b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                self.at += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    self.at += 1;
                }
                return Some(Word::Procedure);
            }
            _ => {}
        }
        let ends = |b: u8| b.is_ascii_whitespace() || b"[](){}<>%".contains(&b);
        self.at += 1;
        while self.at < text.len() && !ends(text[self.at]) && text[self.at] != b'/' {
            self.at += 1;
        }
        let word = std::str::from_utf8(&text[start..self.at]).unwrap_or("?");
        if let Some(name) = word.strip_prefix('/') {
            return Some(Word::Name(name));
        }
        match word.parse::<f64>() {
            Ok(v) => Some(Word::Number(v)),
            Err(_) => Some(Word::Command(word)),
        }
    }
}


impl Words<'_> {
    /// A text in brackets, with its escapes, such as `\(` and `\101`, read.
    fn string(&mut self) -> Vec<u8> {
        let text = self.text;
        let mut out = Vec::new();
        let mut depth = 0;
        while self.at < text.len() {
            let c = text[self.at];
            self.at += 1;
            match c {
                b'(' => {
                    depth += 1;
                    if depth == 1 {
                        continue;
                    }
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                b'\\' => {
                    let Some(&next) = text.get(self.at) else { break };
                    self.at += 1;
                    match next {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' | b'\n' => {}
                        b'0'..=b'7' => {
                            let mut value = u32::from(next - b'0');
                            for _ in 0..2 {
                                match text.get(self.at) {
                                    Some(&d @ b'0'..=b'7') => {
                                        value = value * 8 + u32::from(d - b'0');
                                        self.at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(value as u8);
                        }
                        other => out.push(other),
                    }
                    continue;
                }
                _ => {}
            }
            out.push(c);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: &str = "%!PS-Adobe-3.1 EPSF-3.0\n%%Creator: Adobe Illustrator(R) 30.8\n\
        %%BoundingBox: 0 0 100 50\n%%HiResBoundingBox: 0 0 100 50\n%%EndPageSetup\n\
        1 -1 scale 0 -50 translate\npgsv\n[1 0 0 1 0 0 ]ct\ngsave\nnp\n\
        10 10 mo\n90 10 li\n90 40 li\n10 40 li\ncp\nfalse sop\n/0 \n[/DeviceCMYK] /CSA add_res\n\
        0 1 1 0 cmyk\nf\n%ADOBeginClientInjection: EndPageContent \"AI11EPS\"\n\
        userdict /annotatepage 2 copy known {get exec}{pop pop} ifelse\n\
        %ADOEndClientInjection: EndPageContent \"AI11EPS\"\ngrestore\npgrs\n%%PageTrailer\n";

    #[test]
    fn illustrator_eps_becomes_a_pdf_page() {
        let doc = to_pdf(SMALL.as_bytes()).unwrap();
        let drawn = crate::read::draw_page(&doc, None, false, 72.0, &Default::default(), false).unwrap();
        let sheet = drawn.sheet;
        assert_eq!((sheet.width, sheet.height), (100, 50));
        // A red box, 10 points in from each side.
        assert_eq!(sheet.pixels[25 * 100 + 50], [0, 255, 255, 0, 255]);
        assert_eq!(sheet.pixels[5 * 100 + 50][4], 0);
    }

    #[test]
    fn other_eps_files_are_refused() {
        let other = SMALL.replace("Adobe Illustrator(R) 30.8", "CorelDRAW");
        assert!(to_pdf(other.as_bytes()).unwrap_err().contains("Illustrator"));
        let unknown = SMALL.replace("0 1 1 0 cmyk", "0 1 1 0 cmyk\n1 2 3 rectfill");
        assert!(to_pdf(unknown.as_bytes()).unwrap_err().contains("rectfill"));
    }

    /// Set EPS_IN and EPS_OUT (a PNG) to look at a real file.
    #[test]
    #[ignore = "needs a real file"]
    fn real_file() {
        let doc = open(std::path::Path::new(&std::env::var("EPS_IN").unwrap())).unwrap();
        let dpi: f64 = std::env::var("EPS_DPI").ok().and_then(|v| v.parse().ok()).unwrap_or(50.0);
        let sheet = crate::read::draw_page(&doc, None, false, dpi, &Default::default(), false).unwrap().sheet;
        let pixels = sheet.pixels.iter().flat_map(|&[c, m, y, k, a]| {
            let [r, g, b] = crate::preview::screen([c, m, y, k]).map(|v| v as u8);
            let mix = |v: u8| ((u16::from(v) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
            [mix(r), mix(g), mix(b)]
        });
        image::RgbImage::from_raw(sheet.width as u32, sheet.height as u32, pixels.collect()).unwrap().save(std::env::var("EPS_OUT").unwrap()).unwrap();
    }

    /// A font with one letter, a box 500 wide and high, and text that uses it.
    fn with_text(font_name: &str) -> String {
        use crate::type1::tests::{n, scrambled};
        let steps = [n(50), 248, 236, 13, n(0), n(0), 21, 248, 136, 6, 248, 136, 7, 252, 136, 6, 9, 14];
        let font = format!(
            "%ADOBeginSubsetFont: {font_name} Initial\n12 dict dup begin\n/FontMatrix [0.001 0 0 0.001 0 0] def\n\
             dup /CharStrings\n2 dict dup begin\n/O <{}> |-\nend put\n%ADOEndSubsetFont\n",
            scrambled(&steps)
        );
        SMALL.replace(
            "0 1 1 0 cmyk\nf\n",
            &format!(
                "0 1 1 0 cmyk\nf\n0 0 0 1 cmyk\n{font}/F+Box /Box findfont ct_VMDictPut\n/F+Box*1 \n[79{{/.notdef}}rp /O 176{{/.notdef}}rp]\n\
                 F+Box nf\nF+Box*1 [20 0 0 -20 0 0 ]msf\n20 40 mo\n(OO)[30 0 ]xsh\n"
            ),
        )
    }

    #[test]
    fn text_is_drawn_with_the_font_in_the_file() {
        let doc = to_pdf(with_text("Box").as_bytes()).unwrap();
        let sheet = crate::read::draw_page(&doc, None, false, 72.0, &Default::default(), false).unwrap().sheet;
        // Two black boxes 10 points wide, 10 high, above the line at 40, on the red box.
        let at = |x: usize, y: usize| sheet.pixels[y * 100 + x];
        assert_eq!(at(25, 35), [0, 0, 0, 255, 255]);
        assert_eq!(at(55, 35), [0, 0, 0, 255, 255]);
        assert_eq!(at(45, 35), [0, 255, 255, 0, 255]);
        assert_eq!(at(25, 45)[4], 0);
    }

    #[test]
    fn text_in_a_font_that_is_not_there_needs_a_preview() {
        let error = to_pdf(with_text("Other").as_bytes()).unwrap_err();
        assert!(error.contains("Create Outlines"), "{error}");
    }

    #[test]
    fn dashes_and_spot_colours_are_read() {
        let more = SMALL.replace(
            "0 1 1 0 cmyk\nf\n",
            "[] 0 dsh\n/0 \n<<\n/Name (White)\n/Components [ 0 .5 0 0 ] \n>>\n/CSD add_res\n1 /0 /CSD get_res sepcs\n1 sep\nf\n",
        );
        let doc = to_pdf(more.as_bytes()).unwrap();
        let sheet = crate::read::draw_page(&doc, None, false, 72.0, &Default::default(), false).unwrap().sheet;
        assert_eq!(sheet.pixels[25 * 100 + 50][..2], [0, 128]);
    }
}
