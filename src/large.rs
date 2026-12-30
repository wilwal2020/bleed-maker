//! Puts small sheets on large ones, two on each. Customers send sheets of 45 x 31.7 cm with
//! how many they need written on them, such as "15 ark", and the press takes 70 x 50 cm.
//!
//! The marks and the background of the small sheets are left out, and the large ones get
//! marks of their own. Everything else is copied as it is: shapes stay shapes, and pictures
//! keep all of their pixels.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use lopdf::{
    Dictionary, Document, Object, ObjectId, Stream,
    content::{Content, Operation},
    dictionary,
};

use crate::{
    edit::Edits,
    pdf,
    read::{Matrix, draw_page, get, hidden_layers, inherited, number, numbers, resolve},
    sheet::Sheet,
    thumb::Thumb,
};

/// The sizes of the sheets, in points.
const SMALL: [f64; 2] = [1275.59, 898.71];
pub const LARGE: [f64; 2] = [1984.25, 1417.32];
/// How much smaller or larger they can be, about 5 mm.
const ABOUT: f64 = 14.5;
/// Marks and the words next to them are this close to an edge, in points.
const EDGE: f64 = 40.0;
/// What is inside of this is part of the artwork, but gets no bleed.
pub const NO_BLEED: &[u8] = b"BleedMakerNoBleed";
/// Pixels per inch of the pictures on screen.
const ON_SCREEN: f64 = 40.0;

/// A small sheet that can go on a large one.
pub struct Small {
    pub file: PathBuf,
    /// How many are needed, if that is written on it.
    pub count: Option<u32>,
    /// What it looks like, the way it lies on the large sheet.
    pub thumb: Thumb,
}

/// Two small sheets on a large one, from the left. They can be the same.
#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    pub files: [PathBuf; 2],
    pub name: String,
}

fn is_about(size: [f64; 2], wanted: [f64; 2]) -> bool {
    size.iter().zip(wanted).all(|(size, wanted)| (size - wanted).abs() < ABOUT)
}

fn is_small([wide, high]: [f64; 2]) -> bool {
    is_about([wide, high], SMALL) || is_about([high, wide], SMALL)
}

/// Whether a file has the size of a small sheet. Only reads a little of it.
pub fn may_be_small(file: &Path) -> bool {
    pdf::page_size(file).is_some_and(is_small)
}

/// Whether this is a large sheet in one colour on a background, which is printed as it is.
pub fn is_ready(file: &Path) -> bool {
    if !pdf::page_size(file).is_some_and(|size| is_about(size, LARGE)) {
        return false;
    }
    let Ok(doc) = pdf::open(file) else { return false };
    let Ok(drawn) = draw_page(&doc, None, false, ON_SCREEN, &Edits::default(), true) else { return false };
    let Some(parts) = &drawn.parts else { return false };
    let (background, _) = parts.background([drawn.sheet.width, drawn.sheet.height]);
    let behind: Vec<[u8; 4]> = background.iter().filter_map(|&at| parts.list.get(at)?.colour).map(|[c, m, y, k, _]| [c, m, y, k]).collect();
    let mut artwork = drawn.colours.all.iter().map(|(ink, _)| *ink).filter(|ink| !behind.contains(ink)).peekable();
    // Black is often mixed in more than one way.
    let is_black = |ink: [u8; 4]| ink[3] > 200;
    let first = artwork.peek().copied();
    drawn.picture_dpi.is_none() && !behind.is_empty() && first.is_some() && artwork.all(|ink| Some(ink) == first || is_black(ink) && first.is_some_and(is_black))
}

/// Looks at a small sheet: how many are needed and what it looks like.
pub fn look_at(file: &Path) -> Result<Small, String> {
    let mut doc = pdf::open(file)?;
    let page = only_page(&doc)?;
    let clean = clean(&doc, page)?;
    let (content, resources) = (clean.content, clean.resources);
    let content = doc.add_object(Stream::new(Dictionary::new(), content));
    let dict = doc.get_dictionary_mut(page).map_err(|why| why.to_string())?;
    dict.set("Contents", content);
    dict.set("Resources", resources);
    let mut drawn = draw_page(&doc, None, false, ON_SCREEN, &Edits::default(), false)?;
    crate::bleed::paint_marks(&mut drawn.sheet);
    let sheet = if drawn.sheet.width > drawn.sheet.height { turned(&drawn.sheet) } else { drawn.sheet };
    Ok(Small { file: file.to_owned(), count: clean.count, thumb: Thumb::of_page(&sheet) })
}

/// A quarter turn to the left.
fn turned(sheet: &Sheet) -> Sheet {
    let mut new = sheet.part(sheet.height, sheet.width);
    for (at, pixel) in new.pixels.iter_mut().enumerate() {
        let (x, y) = (at % sheet.height, at / sheet.height);
        *pixel = sheet.pixels[x * sheet.width + sheet.width - 1 - y];
    }
    new
}

fn only_page(doc: &Document) -> Result<ObjectId, String> {
    let pages = doc.get_pages();
    pages.values().next().copied().ok_or_else(|| "This PDF has no pages".into())
}

/// How the sheets are put together at first, by their numbers: those that are needed as
/// often two and two, and one that is left over twice.
pub fn pairs(counts: &[Option<u32>]) -> Vec<[usize; 2]> {
    let mut kinds: Vec<Option<u32>> = Vec::new();
    for count in counts {
        if !kinds.contains(count) {
            kinds.push(*count);
        }
    }
    let of = |kind: Option<u32>| (0..counts.len()).filter(move |&at| counts[at] == kind).collect::<Vec<_>>();
    kinds.into_iter().flat_map(|kind| of(kind).chunks(2).map(|two| [two[0], two[two.len() - 1]]).collect::<Vec<_>>()).collect()
}

/// How many large sheets are needed for these two small ones.
pub fn needed(pair: [usize; 2], counts: &[Option<u32>]) -> Option<u32> {
    match pair {
        [a, b] if a == b => counts[a].map(|count| count.div_ceil(2)),
        // One of them can be needed more often, if they were put together by hand.
        [a, b] => counts[a].max(counts[b]),
    }
}

// ------------------------------------------------------------ taking a sheet apart

/// The drawing of a small sheet without what isn't wanted.
struct Clean {
    content: Vec<u8>,
    resources: Dictionary,
    count: Option<u32>,
}

/// A colour that was chosen, as it is written, and whether it is the black of the marks.
#[derive(Clone, Default, PartialEq)]
struct Ink {
    written: String,
    is_marks: bool,
    is_white: bool,
}

type Area = [f64; 4];
const EVERYWHERE: Area = [f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY];

fn both(a: Area, b: Area) -> Area {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

fn around(points: impl Iterator<Item = (f64, f64)>) -> Area {
    points.fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |a, (x, y)| {
        [a[0].min(x), a[1].min(y), a[2].max(x), a[3].max(y)]
    })
}

fn box_of(matrix: Matrix, [a, b, c, d]: Area) -> Area {
    around([(a, b), (c, b), (c, d), (a, d)].into_iter().map(|(x, y)| matrix.apply(x, y)))
}

#[derive(Clone)]
struct Now {
    matrix: Matrix,
    clip: Area,
    fill: Ink,
    line: Ink,
    /// The name of the font for text.
    font: Vec<u8>,
}

#[derive(PartialEq)]
enum Kind {
    /// With how much of the box around it is filled.
    Shape(f64),
    /// Whether it can be seen through.
    Picture(bool),
    Text,
    Other,
}

/// Something that is painted.
struct Item {
    /// The operations that paint it.
    by: Vec<usize>,
    kind: Kind,
    area: Area,
    ink: Ink,
    layer: Option<Vec<u8>>,
    text: String,
}

/// How many are needed, if that is all that these words say, such as "15 ark".
fn count_in(text: &str) -> Option<u32> {
    let text = text.trim().to_lowercase();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let unit: String = text[digits..].chars().filter(|c| c.is_alphabetic()).collect();
    let is_unit = ["ark", "stk", "sheets", "sheet"].contains(&unit.as_str());
    let plain = text[digits..].chars().all(|c| c.is_alphabetic() || c.is_whitespace() || c == '.');
    (is_unit && plain && (1..=4).contains(&digits)).then(|| text[..digits].parse().ok()).flatten().filter(|&count| count > 0)
}

fn is_marks_black([c, m, y, k]: [f64; 4]) -> bool {
    let (least, most) = (c.min(m).min(y), c.max(m).max(y));
    k > 0.97 && least > 0.23 && most - least < 0.16
}

/// The colour that these operands choose, in the colour space with this name.
fn ink_of(doc: &Document, resources: &Dictionary, space: &[u8], operator: &str, values: &[Object]) -> Ink {
    let numbers: Vec<f64> = values.iter().filter_map(number).collect();
    let written = format!("{} {operator} {values:?}", String::from_utf8_lossy(space));
    let spot = || {
        let spaces = get(doc, resources, b"ColorSpace")?.as_dict().ok()?;
        let space = get(doc, spaces, space)?.as_array().ok()?;
        (space.first()?.as_name().ok()? == b"Separation").then(|| space.get(1)?.as_name().ok()).flatten()
    };
    let is_marks = match (operator.to_ascii_lowercase().as_str(), &numbers[..]) {
        ("k", &[c, m, y, k]) => is_marks_black([c, m, y, k]),
        ("sc" | "scn", &[c, m, y, k]) if space == b"DeviceCMYK" => is_marks_black([c, m, y, k]),
        // The black of the press, or the colour that is on every plate.
        ("sc" | "scn", &[tint]) => tint > 0.9 && spot().is_some_and(|name| name == b"All" || name.starts_with(b"IHT")),
        _ => false,
    };
    let is_white = match (operator.to_ascii_lowercase().as_str(), &numbers[..]) {
        ("k", all) => all.iter().all(|&ink| ink == 0.0),
        ("g" | "rg", all) => all.iter().all(|&light| light == 1.0),
        _ => false,
    };
    Ink { written, is_marks, is_white }
}

/// Finds everything that is painted on a page, the lowest first, and what is in layers
/// that are hidden.
fn items_of(doc: &Document, resources: &Dictionary, content: &Content) -> (Vec<Item>, HashSet<usize>) {
    let hidden_ids = hidden_layers(doc);
    let layer_named = |name: &[u8]| get(doc, resources, b"Properties")?.as_dict().ok()?.get(name).ok();
    let is_hidden = |layer: &Object| -> bool {
        if layer.as_reference().is_ok_and(|id| hidden_ids.contains(&id)) {
            return true;
        }
        let Some(dict) = resolve(doc, layer).as_dict().ok() else { return false };
        match dict.get(b"OCGs") {
            Ok(Object::Reference(id)) if hidden_ids.contains(id) => true,
            Ok(all) => resolve(doc, all)
                .as_array()
                .is_ok_and(|all| !all.is_empty() && all.iter().all(|one| one.as_reference().is_ok_and(|id| hidden_ids.contains(&id)))),
            Err(_) => false,
        }
    };

    let mut now = Now {
        matrix: Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        clip: EVERYWHERE,
        fill: Ink::default(),
        line: Ink::default(),
        font: Vec::new(),
    };
    let (mut fill_space, mut line_space) = (Vec::new(), Vec::new());
    let mut before = Vec::new();
    // The layer of each section that is open, and whether it is hidden.
    let mut sections: Vec<(Option<Vec<u8>>, bool)> = Vec::new();
    let (mut items, mut hidden): (Vec<Item>, _) = (Vec::new(), HashSet::new());
    let mut points: Vec<(f64, f64)> = Vec::new();
    let (mut covered, mut start) = (0.0, (0.0, 0.0));
    let mut clips = false;
    let mut text_at = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    let mut new_line = true;

    for (at, op) in content.operations.iter().enumerate() {
        let args = &op.operands;
        let n = |i: usize| args.get(i).and_then(number).unwrap_or(0.0);
        let name = |i: usize| args.get(i).and_then(|o| o.as_name().ok()).unwrap_or_default();
        let layer = sections.iter().rev().find_map(|(layer, _)| layer.clone());
        let unseen = sections.iter().any(|(_, hidden)| *hidden);
        let mut found = None;
        match op.operator.as_str() {
            "q" => before.push((now.clone(), fill_space.clone(), line_space.clone())),
            "Q" => {
                if let Some(old) = before.pop() {
                    (now, fill_space, line_space) = old;
                }
            }
            "cm" => now.matrix = Matrix([n(0), n(1), n(2), n(3), n(4), n(5)]).then(now.matrix),
            "k" | "g" | "rg" | "sc" | "scn" => now.fill = ink_of(doc, resources, &fill_space, &op.operator, args),
            "K" | "G" | "RG" | "SC" | "SCN" => now.line = ink_of(doc, resources, &line_space, &op.operator, args),
            "cs" => fill_space = name(0).to_vec(),
            "CS" => line_space = name(0).to_vec(),
            "BMC" => sections.push((None, false)),
            "BDC" => {
                let layer = (name(0) == b"OC").then(|| layer_named(name(1))).flatten();
                sections.push((layer.map(|_| name(1).to_vec()), layer.is_some_and(&is_hidden)));
            }
            "EMC" => {
                sections.pop();
            }

            "m" | "l" | "c" | "v" | "y" | "re" => {
                let mut to = |x: f64, y: f64, starts: bool| {
                    let place = now.matrix.apply(x, y);
                    if starts {
                        start = place;
                    } else if let Some(&(px, py)) = points.last() {
                        // Twice the area between this line and where the shape starts.
                        covered += (px - start.0) * (place.1 - start.1) - (place.0 - start.0) * (py - start.1);
                    }
                    points.push(place);
                };
                match op.operator.as_str() {
                    "re" => {
                        let (x, y, w, h) = (n(0), n(1), n(2), n(3));
                        to(x, y, true);
                        [(x + w, y), (x + w, y + h), (x, y + h)].into_iter().for_each(|(x, y)| to(x, y, false));
                    }
                    first => args.chunks(2).for_each(|two| {
                        if let [x, y] = two {
                            to(number(x).unwrap_or(0.0), number(y).unwrap_or(0.0), first == "m");
                        }
                    }),
                }
            }
            "W" | "W*" => clips = true,
            "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "S" | "s" | "n" | "sh" => {
                let area = both(around(points.iter().copied()), now.clip);
                let filled = !matches!(op.operator.as_str(), "S" | "s" | "n");
                match op.operator.as_str() {
                    "n" => {}
                    "sh" => found = Some((Kind::Shape(1.0), now.clip, Ink::default())),
                    _ => {
                        let whole = around(points.iter().copied());
                        let part = covered.abs() / 2.0 / ((whole[2] - whole[0]) * (whole[3] - whole[1])).max(1e-6);
                        let ink = if filled { now.fill.clone() } else { now.line.clone() };
                        found = Some((Kind::Shape(if filled { part } else { 0.0 }), area, ink));
                    }
                }
                if op.operator != "sh" {
                    if std::mem::take(&mut clips) {
                        now.clip = area;
                    }
                    points.clear();
                    covered = 0.0;
                }
            }
            "Do" => {
                let object = get(doc, resources, b"XObject").and_then(|o| o.as_dict().ok()).and_then(|all| get(doc, all, name(0)));
                if let Some(stream) = object.and_then(|o| o.as_stream().ok()) {
                    let dict = &stream.dict;
                    if dict.get(b"OC").is_ok_and(&is_hidden) {
                        hidden.insert(at);
                    }
                    let is_form = get(doc, dict, b"Subtype").and_then(|o| o.as_name().ok()) == Some(b"Form");
                    found = Some(if is_form {
                        let own = get(doc, dict, b"Matrix").map(|m| numbers(doc, m)).and_then(|m| <[f64; 6]>::try_from(m).ok());
                        let matrix = own.map_or(now.matrix, |own| Matrix(own).then(now.matrix));
                        let size = get(doc, dict, b"BBox").map(|b| numbers(doc, b)).and_then(|b| Area::try_from(b).ok());
                        (Kind::Other, both(box_of(matrix, size.unwrap_or(EVERYWHERE)), now.clip), Ink::default())
                    } else {
                        let see_through = dict.has(b"SMask") || dict.has(b"Mask") || dict.has(b"ImageMask");
                        (Kind::Picture(see_through), both(box_of(now.matrix, [0.0, 0.0, 1.0, 1.0]), now.clip), Ink::default())
                    });
                }
            }

            "BT" => (text_at, new_line) = (Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), true),
            "Tf" => now.font = name(0).to_vec(),
            "Tm" => (text_at, new_line) = (Matrix([n(0), n(1), n(2), n(3), n(4), n(5)]), true),
            "Td" | "TD" => (text_at, new_line) = (Matrix([1.0, 0.0, 0.0, 1.0, n(0), n(1)]).then(text_at), true),
            "T*" => new_line = true,
            "Tj" | "TJ" | "'" | "\"" => {
                let text = words(doc, resources, &now.font, args.last());
                let (x, y) = text_at.then(now.matrix).apply(0.0, 0.0);
                new_line |= matches!(op.operator.as_str(), "'" | "\"");
                match items.last_mut().filter(|last| last.kind == Kind::Text && !new_line && !unseen) {
                    Some(line) => {
                        line.by.push(at);
                        line.text.push_str(&text);
                    }
                    None => items.push(Item { by: vec![at], kind: Kind::Text, area: [x, y, x, y], ink: now.fill.clone(), layer: layer.clone(), text }),
                }
                new_line = false;
                if unseen {
                    hidden.insert(at);
                    items.pop();
                    new_line = true;
                }
            }
            _ => {}
        }
        if let Some((kind, area, ink)) = found {
            if unseen {
                hidden.insert(at);
            } else if !hidden.contains(&at) {
                items.push(Item { by: vec![at], kind, area, ink, layer, text: String::new() });
            }
        }
    }
    (items, hidden)
}

/// What some text says.
fn words(doc: &Document, resources: &Dictionary, font: &[u8], shown: Option<&Object>) -> String {
    let font = get(doc, resources, b"Font").and_then(|o| o.as_dict().ok()).and_then(|all| get(doc, all, font)).and_then(|o| o.as_dict().ok());
    let encoding = font.and_then(|font| font.get_font_encoding(doc).ok());
    let one = |object: &Object| {
        let bytes = object.as_str().ok()?;
        let read = encoding.as_ref().and_then(|encoding| Document::decode_text(encoding, bytes).ok());
        Some(read.unwrap_or_else(|| bytes.iter().map(|&b| char::from(b)).collect::<String>()))
    };
    match shown {
        Some(Object::Array(all)) => all.iter().filter_map(one).collect(),
        Some(object) => one(object).unwrap_or_default(),
        None => String::new(),
    }
}

/// The drawing of a page without its marks, the words next to them, its background and
/// everything in hidden layers.
fn clean(doc: &Document, page_id: ObjectId) -> Result<Clean, String> {
    let failed = |why: lopdf::Error| format!("Can't read this PDF ({why})");
    let page = doc.get_dictionary(page_id).map_err(failed)?;
    let edges = inherited(doc, page, b"MediaBox").map(|o| numbers(doc, o)).unwrap_or_default();
    let [a, b, c, d] = edges[..] else { return Err("This PDF has no page size".into()) };
    let page_area = [a.min(c), b.min(d), a.max(c), b.max(d)];
    let empty = Dictionary::new();
    let resources = inherited(doc, page, b"Resources").and_then(|r| r.as_dict().ok()).unwrap_or(&empty);
    let content = Content::decode(&doc.get_page_content(page_id)).map_err(failed)?;
    let (items, mut gone) = items_of(doc, resources, &content);

    let counts: Vec<Option<u32>> = items.iter().map(|item| (item.kind == Kind::Text).then(|| count_in(&item.text)).flatten()).collect();
    // A layer with only things in that black has nothing but marks and words about them.
    let only_marks = |layer: &Option<Vec<u8>>| {
        let mut own = items.iter().zip(&counts).filter(|(item, count)| item.layer == *layer && count.is_none()).peekable();
        layer.is_some() && own.peek().is_some() && own.all(|(item, _)| item.ink.is_marks)
    };
    let near_edge = |area: Area| {
        let [left, bottom, right, top] = page_area;
        area[2] < left + EDGE || area[0] > right - EDGE || area[3] < bottom + EDGE || area[1] > top - EDGE
    };
    let is_mark = |item: &Item| item.ink.is_marks && (near_edge(item.area) || only_marks(&item.layer));
    let marks: Vec<bool> = items.iter().zip(&counts).map(|(item, count)| count.is_none() && is_mark(item)).collect();

    // The background is at the bottom and fills the page, with artwork on top of it.
    let fills = |item: &Item| {
        let seen = both(item.area, page_area);
        let along = |from: usize| (seen[from + 2] - seen[from]) >= (page_area[from + 2] - page_area[from]) * 0.95;
        let solid = match item.kind {
            Kind::Shape(part) => part > 0.9,
            Kind::Picture(see_through) => !see_through,
            _ => false,
        };
        solid && along(0) && along(1)
    };
    let artwork: Vec<usize> = (0..items.len()).filter(|&at| !marks[at] && counts[at].is_none()).collect();
    let bottom: Vec<usize> = artwork.iter().copied().take_while(|&at| fills(&items[at])).collect();
    if bottom.len() < artwork.len() {
        // Shapes in the very same colour look like holes in the artwork.
        let inks: Vec<&Ink> = bottom.iter().map(|&at| &items[at].ink).filter(|ink| !ink.is_white && !ink.written.is_empty()).collect();
        let alike = |at: &usize| bottom.contains(at) || matches!(items[*at].kind, Kind::Shape(_)) && inks.contains(&&items[*at].ink);
        gone.extend(artwork.iter().filter(|at| alike(at)).flat_map(|&at| items[at].by.clone()));
    }
    gone.extend(items.iter().zip(&marks).filter(|(_, mark)| **mark).flat_map(|(item, _)| item.by.clone()));
    let labels: HashSet<usize> = items.iter().zip(&counts).filter(|(_, count)| count.is_some()).flat_map(|(item, _)| item.by.clone()).collect();

    let mut operations = Vec::with_capacity(content.operations.len());
    for (at, op) in content.operations.into_iter().enumerate() {
        let is_shape = matches!(op.operator.as_str(), "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "S" | "s");
        match () {
            // The path can still be one to clip by.
            () if gone.contains(&at) && is_shape => operations.push(Operation::new("n", Vec::new())),
            () if gone.contains(&at) => {}
            () if labels.contains(&at) => {
                operations.push(Operation::new("BMC", vec![Object::Name(NO_BLEED.to_vec())]));
                operations.push(op);
                operations.push(Operation::new("EMC", Vec::new()));
            }
            // The layers themselves aren't copied.
            () if op.operator == "BDC" && op.operands.get(1).is_some_and(|o| o.as_name().is_ok()) => {
                operations.push(Operation::new("BMC", vec![Object::Name(b"Layer".to_vec())]));
            }
            () => operations.push(op),
        }
    }
    let mut resources = resources.clone();
    resources.remove(b"Properties");
    let content = Content { operations }.encode().map_err(failed)?;
    Ok(Clean { content, resources, count: counts.into_iter().flatten().next() })
}

// ------------------------------------------------------------- making large sheets

/// The marks of the large sheet, in points from the bottom left: boxes, and the middles of
/// the rings with a cross.
const BOXES: [Area; 6] = [
    [24.56, 1100.77, 52.91, 1114.97],
    [527.60, 11.07, 555.94, 25.27],
    [1522.57, 9.80, 1550.92, 24.00],
    [1917.27, 956.85, 1931.48, 985.20],
    [1931.48, 956.85, 1945.68, 985.20],
    [1917.35, 1096.86, 1945.69, 1111.06],
];
const RINGS: [[f64; 2]; 5] = [[36.06, 26.13], [1022.94, 24.49], [1961.73, 29.41], [32.25, 1346.20], [1957.92, 1345.48]];
/// The room between the marks. The small sheets fit in it as a whole.
const ROOM: Area = [52.91, 33.64, 1917.27, 1337.97];
const SPOT: &str = "IHT#20BLACK";
const SPOT_CMYK: [f64; 4] = [0.301961, 0.301961, 0.301961, 1.0];

fn marks() -> String {
    let mut out = format!("/{SPOT} cs 1 scn\n");
    let bar = |[a, b, c, d]: Area| format!("{a:.3} {b:.3} {:.3} {:.3} re\nf\n", c - a, d - b);
    BOXES.into_iter().for_each(|area| out += &bar(area));
    for [x, y] in RINGS {
        // A circle and one inside of it, the other way around.
        for (r, way) in [(7.51, 1.0), (6.66, -1.0)] {
            let k = r * 0.5523;
            out += &format!("{:.3} {y:.3} m\n", x + r);
            for [a, b, c] in [[[r, k], [k, r], [0.0, r]], [[-k, r], [-r, k], [-r, 0.0]], [[-r, -k], [-k, -r], [0.0, -r]], [[k, -r], [r, -k], [r, 0.0]]] {
                let p = |[px, py]: [f64; 2]| format!("{:.3} {:.3}", x + px, y + py * way);
                out += &format!("{} {} {} c\n", p(a), p(b), p(c));
            }
            out += "h\n";
        }
        out += "f\n";
        out += &bar([x - 0.425, y - 7.09, x + 0.425, y + 7.09]);
        // One of them sits higher in the template of the press, and is kept that way.
        let y = if (x, y) == (1957.92, 1345.48) { 1352.345 } else { y };
        out += &bar([x - 7.09, y - 0.425, x + 7.09, y + 0.425]);
    }
    out
}

/// Where the middles of the two small sheets go, for sheets this wide once they are turned.
fn middles(wide: [f64; 2]) -> [[f64; 2]; 2] {
    let [left, bottom, right, top] = ROOM;
    // As much room between them as at the sides.
    let gap = (right - left - wide[0] - wide[1]) / 3.0;
    let y = (bottom + top) / 2.0;
    [[left + gap + wide[0] / 2.0, y], [right - gap - wide[1] / 2.0, y]]
}

/// Where the marks are, by their middles, and how large they are.
pub fn marks_at() -> impl Iterator<Item = [f64; 4]> {
    let boxes = BOXES.into_iter().map(|[a, b, c, d]| [(a + c) / 2.0, (b + d) / 2.0, c - a, d - b]);
    boxes.chain(RINGS.into_iter().map(|[x, y]| [x, y, 15.0, 15.0]))
}

/// The middle of the left (0) or right (1) small sheet.
pub fn middle_of(side: usize) -> [f64; 2] {
    middles([SMALL[1]; 2])[side]
}

/// Makes a large sheet with these two on it, in this folder. Nothing that is there already
/// is replaced.
pub fn make(pair: &Pair, folder: &Path) -> Result<PathBuf, String> {
    let failed = |why: &dyn std::fmt::Display| format!("Couldn't make {}: {why}", pair.name);
    let mut out = Document::with_version("1.6");
    let mut forms = Vec::new();
    let mut hidden: Vec<ObjectId> = Vec::new();
    for (at, file) in pair.files.iter().enumerate() {
        if at == 1 && *file == pair.files[0] {
            let first = forms[0];
            forms.push(first);
            continue;
        }
        let named = |why: String| format!("{}: {why}", crate::parts::file_name(file));
        let mut doc = pdf::open(file).map_err(named)?;
        doc.renumber_objects_with(out.max_id + 1);
        let page_id = only_page(&doc).map_err(named)?;
        let clean = clean(&doc, page_id).map_err(named)?;
        let page = doc.get_dictionary(page_id).map_err(|why| failed(&why))?;
        let edges = inherited(&doc, page, b"MediaBox").map(|o| numbers(&doc, o)).unwrap_or_default();
        let [a, b, c, d] = edges[..] else { return Err(named("it has no page size".into())) };
        let area = [a.min(c), b.min(d), a.max(c), b.max(d)];
        let unit = page.get(b"UserUnit").ok().and_then(number).unwrap_or(1.0);
        let mut form = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => area.map(Object::Real).to_vec(),
            "Resources" => clean.resources,
        };
        if let Ok(group) = page.get(b"Group") {
            form.set("Group", group.clone());
        }
        hidden.extend(hidden_layers(&doc));
        out.max_id = doc.max_id;
        out.objects.extend(doc.objects);
        let mut form = Stream::new(form, clean.content);
        let _ = form.compress();
        forms.push((out.add_object(form), area, unit));
    }

    // Those that are wider than high are turned to the left.
    let is_turned = |[a, b, c, d]: Area| c - a > d - b;
    let wide = [0, 1].map(|at: usize| {
        let (_, area @ [a, b, c, d], unit) = forms[at];
        unit * if is_turned(area) { d - b } else { c - a }
    });
    let mut page = String::new();
    for (at, ((_, area, unit), [x, y])) in forms.iter().zip(middles(wide)).enumerate() {
        let (cx, cy) = ((area[0] + area[2]) / 2.0 * unit, (area[1] + area[3]) / 2.0 * unit);
        page += &match is_turned(*area) {
            true => format!("q 0 {unit} {:.4} 0 {:.4} {:.4} cm /M{at} Do Q\n", -unit, x + cy, y - cx),
            false => format!("q {unit} 0 0 {unit} {:.4} {:.4} cm /M{at} Do Q\n", x - cx, y - cy),
        };
    }
    page += &marks();
    let mut content = Stream::new(Dictionary::new(), page.into_bytes());
    let _ = content.compress();
    let content = out.add_object(content);
    let tint = dictionary! {
        "FunctionType" => 2,
        "Domain" => vec![0.into(), 1.into()],
        "C0" => vec![0.into(), 0.into(), 0.into(), 0.into()],
        "C1" => SPOT_CMYK.map(Object::Real).to_vec(),
        "N" => 1,
    };
    let spot_name = Object::Name(b"IHT BLACK".to_vec());
    let spot = vec![Object::Name(b"Separation".to_vec()), spot_name, Object::Name(b"DeviceCMYK".to_vec()), Object::Dictionary(tint)];
    let mut spaces = Dictionary::new();
    spaces.set("IHT BLACK", spot);
    let pages_id = out.new_object_id();
    let page = out.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), LARGE[0].into(), LARGE[1].into()],
        "Resources" => dictionary! {
            "XObject" => dictionary! { "M0" => forms[0].0, "M1" => forms[1].0 },
            "ColorSpace" => spaces,
        },
        "Contents" => content,
    });
    out.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let catalog = out.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    out.trailer.set("Root", catalog);
    out.prune_objects();
    // Layers that something deeper down is still in stay hidden.
    hidden.retain(|id| out.objects.contains_key(id));
    if !hidden.is_empty() {
        let all: Vec<Object> = hidden.into_iter().map(Object::Reference).collect();
        let layers = dictionary! { "OCGs" => all.clone(), "D" => dictionary! { "OFF" => all } };
        out.get_dictionary_mut(catalog).map_err(|why| failed(&why))?.set("OCProperties", layers);
    }

    std::fs::create_dir_all(folder).map_err(|why| failed(&why))?;
    let names = (1..).map(|number| if number == 1 { format!("{}.pdf", pair.name) } else { format!("{} ({number}).pdf", pair.name) });
    let to = names.map(|name| folder.join(name)).find(|place| !place.exists()).expect("there is always a free number");
    // Never half a file under the real name.
    let mut temporary = to.as_os_str().to_owned();
    temporary.push(".saving");
    let temporary = PathBuf::from(temporary);
    let saved = out.save(&temporary).map_err(|why| failed(&why)).and_then(|_| std::fs::rename(&temporary, &to).map_err(|why| failed(&why)));
    if saved.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    saved.map(|()| to)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::read::draw_sheet;

    #[test]
    fn counts_are_read() {
        for (text, count) in [("15 ark", Some(15)), (" 20  Ark ", Some(20)), ("8 stk.", Some(8)), ("15ark", Some(15))] {
            assert_eq!(count_in(text), count, "{text}");
        }
        for text in ["ark", "# riktig indigo ark", "0 ark", "15 ark til", "23122026", "Klasse 15", "", "15 år"] {
            assert_eq!(count_in(text), None, "{text}");
        }
    }

    #[test]
    fn sheets_that_are_needed_as_often_go_together() {
        let all = [Some(15); 5];
        assert_eq!(pairs(&all), [[0, 1], [2, 3], [4, 4]]);
        assert_eq!(needed([0, 1], &all), Some(15));
        // One that is left over is there twice, so half is enough.
        assert_eq!(needed([4, 4], &all), Some(8));
        let mixed = [Some(20), Some(25), Some(20), None];
        assert_eq!(pairs(&mixed), [[0, 2], [1, 1], [3, 3]]);
        assert_eq!((needed([1, 1], &mixed), needed([0, 1], &mixed), needed([3, 3], &mixed)), (Some(13), Some(25), None));
        assert!(pairs(&[]).is_empty());
    }

    /// A small sheet like those of customers: a background in a layer, marks with words
    /// about them in another, and the count with a red and a green logo in the last.
    pub fn small_sheet(name: &str, count: u32, hidden: bool) -> PathBuf {
        let mut doc = Document::with_version("1.6");
        let layers: Vec<ObjectId> =
            ["Back", "Marks", "Art"].iter().map(|name| doc.add_object(dictionary! { "Type" => "OCG", "Name" => Object::string_literal(*name) })).collect();
        let font = crate::font::tests::embedded(&mut doc);
        let content = format!(
            "/OC /L0 BDC 0.5 0 0 0 k 0 0 1275.59 898.71 re f EMC\n\
             /OC /L1 BDC 0.3 0.3 0.3 1 k 10 10 14 14 re f 1250 870 14 14 re f 40 885 60 8 re f 0 4 1275 1 re f EMC\n\
             /OC /L2 BDC 0 1 1 0 k 100 100 300 200 re f 1 0 1 0 k 900 600 200 200 re f\n\
             0 0 0 1 k BT /F0 20 Tf 1 0 0 1 250 860 Tm [({count} ar) -4 (k)] TJ ET EMC\n"
        );
        let content = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        let pages = doc.new_object_id();
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => content,
            "MediaBox" => vec![0.into(), 0.into(), 1275.59.into(), 898.71.into()],
            "Resources" => dictionary! {
                "Font" => dictionary! { "F0" => font },
                "Properties" => dictionary! { "L0" => layers[0], "L1" => layers[1], "L2" => layers[2] },
            },
        });
        doc.objects.insert(pages, dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }.into());
        let all: Vec<Object> = layers.iter().map(|&id| id.into()).collect();
        let off: Vec<Object> = if hidden { vec![layers[0].into()] } else { Vec::new() };
        let layers = dictionary! { "OCGs" => all, "D" => dictionary! { "OFF" => off } };
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages, "OCProperties" => layers });
        doc.trailer.set("Root", catalog);
        let folder = std::env::temp_dir().join(format!("bleed-maker-large-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(name);
        doc.save(&file).unwrap();
        file
    }

    #[test]
    fn two_small_sheets_become_a_large_one() {
        let (a, b) = (small_sheet("make a.ai", 15, true), small_sheet("make b.ai", 15, false));
        assert!(may_be_small(&a) && !is_ready(&a));
        assert_eq!([&a, &b].map(|file| look_at(file).unwrap().count), [Some(15); 2]);
        let folder = a.parent().unwrap().join("made");
        let _ = std::fs::remove_dir_all(&folder);
        let pair = Pair { files: [a.clone(), b.clone()], name: "23122026 - Ark 1 - 15 stk".into() };
        let made = make(&pair, &folder).unwrap();
        assert_eq!(made.file_name().unwrap(), "23122026 - Ark 1 - 15 stk.pdf");
        assert!(!crate::worker::is_ours(&made));
        // A second one doesn't replace the first.
        assert_eq!(make(&pair, &folder).unwrap().file_name().unwrap(), "23122026 - Ark 1 - 15 stk (2).pdf");

        let drawn = draw_sheet(&made, false, crate::sheet::DPI).unwrap();
        let sheet = &drawn.sheet;
        assert!(drawn.found_marks);
        let at = |x: f64, y: f64| sheet.pixels[((LARGE[1] - y) / 72.0 * 300.0) as usize * sheet.width + (x / 72.0 * 300.0) as usize];
        for [x, y] in middles([898.71; 2]) {
            // From the middle of a small sheet, turned to the left.
            let small = |px: f64, py: f64| at(x - (py - 898.71 / 2.0), y + (px - 1275.59 / 2.0));
            assert_eq!(small(250.0, 200.0), [0, 255, 255, 0, 255], "the red logo");
            assert_eq!(small(1000.0, 700.0), [255, 0, 255, 0, 255], "the green logo");
            for (px, py) in [(600.0, 450.0), (17.0, 17.0), (1257.0, 877.0), (70.0, 889.0), (640.0, 4.5)] {
                assert_eq!(small(px, py)[4], 0, "no background and no small marks at {px} {py}");
            }
        }
        // The count is there on both, but gets no bleed, like the marks.
        let label = |&&(at, _): &&(usize, _)| {
            let (x, y) = ((at % sheet.width) as f64 * 0.24, LARGE[1] - (at / sheet.width) as f64 * 0.24);
            x > 60.0 && x < 1900.0 && y > 40.0 && y < 1330.0
        };
        assert!(sheet.marks.iter().filter(label).count() > 200);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn large_sheets_in_one_colour_are_ready() {
        let file = std::env::temp_dir().join(format!("bleed-maker-ready-{}.pdf", std::process::id()));
        let is_ready_with = |artwork: &str| {
            let mut doc = Document::with_version("1.5");
            crate::read::tests::page_with_size(&mut doc, [1984, 1417], &format!("0.4 0 0.3 0 k 0 0 1984 1417 re f {artwork}"));
            doc.save(&file).unwrap();
            is_ready(&file)
        };
        assert!(is_ready_with("0 0 0 1 k 500 500 300 300 re f 0.75 0.68 0.67 0.9 k 900 500 300 300 re f"));
        assert!(is_ready_with("0 1 1 0 k 500 500 300 300 re f"));
        // These get bleed like any other.
        assert!(!is_ready_with("0 1 1 0 k 500 500 300 300 re f 0 0 0 1 k 900 500 300 300 re f"));
        assert!(!is_ready_with(""));
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn the_same_sheet_can_be_there_twice() {
        let file = small_sheet("twice.ai", 15, true);
        let folder = file.parent().unwrap().join("made twice");
        let made = make(&Pair { files: [file.clone(), file.clone()], name: "Ark 3".into() }, &folder).unwrap();
        let sheet = crate::read::read_sheet(&made, false).unwrap();
        let red = sheet.pixels.iter().filter(|pixel| **pixel == [0, 255, 255, 0, 255]).count();
        let one = (300.0f64 / 72.0 * 300.0) * (200.0 / 72.0 * 300.0);
        assert!((red as f64 / one - 2.0).abs() < 0.02, "{red} {one}");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// Makes large sheets of the files in RUSS, to look at them by hand.
    #[test]
    #[ignore]
    fn real_sheets() {
        let folder = PathBuf::from(std::env::var_os("RUSS").expect("a folder"));
        let mut files: Vec<PathBuf> = std::fs::read_dir(&folder).unwrap().map(|file| file.unwrap().path()).collect();
        files.sort();
        let mut small = Vec::new();
        for file in files {
            let start = std::time::Instant::now();
            let name = crate::parts::file_name(&file).to_string();
            if may_be_small(&file) {
                let look = look_at(&file).unwrap();
                println!("{name}: {:?} in {:.2?}", look.count, start.elapsed());
                small.push(look);
            } else {
                println!("{name}: ready {} in {:.2?}", is_ready(&file), start.elapsed());
            }
        }
        let counts: Vec<_> = small.iter().map(|small| small.count).collect();
        for (at, pair) in pairs(&counts).into_iter().enumerate() {
            let start = std::time::Instant::now();
            let name = format!("23122026 - Ark {} - {} stk", at + 1, needed(pair, &counts).unwrap_or(0));
            let made = make(&Pair { files: pair.map(|at| small[at].file.clone()), name }, &PathBuf::from(std::env::var_os("RUSS_TO").unwrap())).unwrap();
            println!("{} in {:.2?}", made.display(), start.elapsed());
        }
    }
}
