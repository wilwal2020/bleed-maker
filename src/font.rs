//! The small amount of live text on the sheets, like the job name in the margin.

use std::collections::HashMap;

use lopdf::{Dictionary, Document, Object};
use tiny_skia::{Path, PathBuilder};
use ttf_parser::{Face, GlyphId, OutlineBuilder, cff::Table};

use crate::read::{Matrix, Result, get, number, numbers, resolve, unsupported};

pub struct Font {
    data: Vec<u8>,
    kind: Kind,
}

enum Kind {
    /// One byte per letter: a TrueType font, or a compact Type 1 one.
    Simple {
        true_type: bool,
        widths: Vec<f64>,
        first: usize,
        /// Glyph names the file sets itself, on top of the standard ones.
        renamed: Vec<(u8, String)>,
    },
    /// Two bytes per letter, which number the letters of the font. That is how most
    /// programs keep text now.
    Numbered {
        true_type: bool,
        /// Where each number is in the font, if that isn't the number itself.
        glyphs: Option<Vec<u16>>,
        widths: HashMap<u32, f64>,
        usual_width: f64,
    },
}

impl Font {
    pub fn load(doc: &Document, font: &Dictionary) -> Result<Self> {
        let other = || unsupported("live text in a font type other than Type 1 or TrueType");
        let kind = get(doc, font, b"Subtype").and_then(|o| o.as_name().ok());
        if kind == Some(b"Type0") {
            return Self::numbered(doc, font).ok_or_else(other);
        }
        let true_type = match kind {
            Some(b"Type1") => false,
            Some(b"TrueType") => true,
            _ => return Err(other()),
        };
        let about = get(doc, font, b"FontDescriptor").and_then(|d| d.as_dict().ok());
        let embedded = |key: &[u8]| about.and_then(|d| get(doc, d, key)).is_some();
        let file = about
            .and_then(|d| get(doc, d, if true_type { b"FontFile2" } else { b"FontFile3" }))
            .and_then(|f| f.as_stream().ok());
        let (data, true_type) = match file {
            Some(file) => (file.get_plain_content().map_err(|e| format!("Can't read a font in this PDF ({e})"))?, true_type),
            // A common font that the file leaves out, which Windows has one like.
            None if !embedded(b"FontFile") && !embedded(b"FontFile2") && !embedded(b"FontFile3") => {
                let name = get(doc, font, b"BaseFont").and_then(|n| n.as_name().ok()).unwrap_or_default();
                (system_font(&String::from_utf8_lossy(name)).ok_or_else(other)?, true)
            }
            None => return Err(other()),
        };
        let readable = if true_type { Face::parse(&data, 0).is_ok() } else { Table::parse(&data).is_some() };
        if !readable {
            return Err(other());
        }
        let mut renamed = Vec::new();
        let changes = get(doc, font, b"Encoding")
            .and_then(|e| e.as_dict().ok())
            .and_then(|e| get(doc, e, b"Differences"))
            .and_then(|d| d.as_array().ok());
        let mut code = 0_u8;
        for item in changes.into_iter().flatten() {
            match resolve(doc, item) {
                Object::Integer(i) => code = *i as u8,
                Object::Name(name) => {
                    renamed.push((code, String::from_utf8_lossy(name).into_owned()));
                    code = code.wrapping_add(1);
                }
                _ => {}
            }
        }
        let kind = Kind::Simple {
            true_type,
            widths: get(doc, font, b"Widths").map(|w| numbers(doc, w)).unwrap_or_default(),
            first: get(doc, font, b"FirstChar").and_then(number).unwrap_or(0.0) as usize,
            renamed,
        };
        Ok(Self { data, kind })
    }

    /// A font of two bytes per letter, with those bytes as the letter's number.
    fn numbered(doc: &Document, font: &Dictionary) -> Option<Self> {
        let encoding = get(doc, font, b"Encoding").and_then(|e| e.as_name().ok())?;
        if encoding != b"Identity-H" {
            return None;
        }
        let inner = get(doc, font, b"DescendantFonts")
            .and_then(|d| d.as_array().ok())
            .and_then(|d| d.first())
            .and_then(|d| resolve(doc, d).as_dict().ok())?;
        let about = get(doc, inner, b"FontDescriptor").and_then(|d| d.as_dict().ok())?;
        let true_type = match get(doc, inner, b"Subtype").and_then(|o| o.as_name().ok())? {
            b"CIDFontType2" => true,
            b"CIDFontType0" => false,
            _ => return None,
        };
        let file = get(doc, about, if true_type { b"FontFile2" } else { b"FontFile3" })?.as_stream().ok()?;
        let mut data = file.get_plain_content().ok()?;
        let mut true_type = true_type;
        let opentype = get(doc, &file.dict, b"Subtype").and_then(|o| o.as_name().ok()) == Some(b"OpenType");
        if opentype {
            // A whole font, of which only the compact Type 1 part is used, or its TrueType part.
            let face = Face::parse(&data, 0).ok()?;
            match face.raw_face().table(ttf_parser::Tag::from_bytes(b"CFF ")) {
                Some(cff) => data = cff.to_vec(),
                None => true_type = true,
            }
        }
        let glyphs = if true_type {
            Face::parse(&data, 0).ok()?;
            match get(doc, inner, b"CIDToGIDMap") {
                Some(Object::Stream(map)) => {
                    let map = map.get_plain_content().ok()?;
                    Some(map.chunks_exact(2).map(|pair| u16::from_be_bytes([pair[0], pair[1]])).collect())
                }
                _ => None,
            }
        } else {
            // Letters can be stored in another order than they are numbered.
            let table = Table::parse(&data)?;
            let count = table.number_of_glyphs();
            let numbers: Vec<(u16, u16)> =
                (0..count).filter_map(|glyph| table.glyph_cid(GlyphId(glyph)).map(|number| (number, glyph))).collect();
            let largest = numbers.iter().map(|&(number, _)| number).max();
            largest.map(|largest| {
                let mut glyphs = vec![0; usize::from(largest) + 1];
                for (number, glyph) in numbers {
                    glyphs[usize::from(number)] = glyph;
                }
                glyphs
            })
        };
        let mut widths = HashMap::new();
        let list = get(doc, inner, b"W").and_then(|w| w.as_array().ok()).map(Vec::as_slice).unwrap_or_default();
        let mut at = 0;
        while at < list.len() {
            let Some(start) = number(resolve(doc, &list[at])) else { break };
            match list.get(at + 1).map(|o| resolve(doc, o)) {
                Some(Object::Array(each)) => {
                    for (i, width) in each.iter().filter_map(|w| number(resolve(doc, w))).enumerate() {
                        widths.insert(start as u32 + i as u32, width / 1000.0);
                    }
                    at += 2;
                }
                Some(end) => {
                    let (Some(end), Some(width)) = (number(end), list.get(at + 2).and_then(|w| number(resolve(doc, w)))) else { break };
                    for code in start as u32..=(end as u32).min(start as u32 + 0xFFFF) {
                        widths.insert(code, width / 1000.0);
                    }
                    at += 3;
                }
                None => break,
            }
        }
        let usual_width = get(doc, inner, b"DW").and_then(number).unwrap_or(1000.0) / 1000.0;
        Some(Self { data, kind: Kind::Numbered { true_type, glyphs, widths, usual_width } })
    }

    /// The letters in a piece of text, and whether each is a single byte.
    pub fn codes(&self, text: &[u8]) -> Vec<(u32, bool)> {
        match self.kind {
            Kind::Simple { .. } => text.iter().map(|&b| (u32::from(b), true)).collect(),
            Kind::Numbered { .. } => text.chunks(2).map(|pair| (pair.iter().fold(0, |n, &b| n << 8 | u32::from(b)), false)).collect(),
        }
    }

    /// How far to move on after this letter, for text of size 1.
    pub fn width(&self, code: u32) -> f64 {
        match &self.kind {
            Kind::Simple { widths, first, true_type, renamed } => {
                let width = (code as usize).checked_sub(*first).and_then(|i| widths.get(i));
                match width {
                    Some(width) => width / 1000.0,
                    // A font from Windows, whose letters are as wide as the font has them.
                    None if widths.is_empty() && *true_type => self.own_width(code as u8, renamed).unwrap_or(0.0),
                    None => 0.0,
                }
            }
            Kind::Numbered { widths, usual_width, .. } => widths.get(&code).copied().unwrap_or(*usual_width),
        }
    }

    /// The letter's shape, or nothing for a space.
    pub fn outline(&self, code: u32, place: Matrix) -> Result<Option<Path>> {
        let missing = || unsupported(&format!("a letter that is missing from its font (code {code})"));
        let (true_type, renamed) = match &self.kind {
            Kind::Numbered { true_type, glyphs, .. } => {
                let glyph = match glyphs {
                    Some(glyphs) => glyphs.get(code as usize).copied().unwrap_or(0),
                    None => u16::try_from(code).map_err(|_| missing())?,
                };
                return Ok(self.glyph_outline(*true_type, GlyphId(glyph), place));
            }
            Kind::Simple { true_type, renamed, .. } => (*true_type, renamed),
        };
        let code = code as u8;
        let name = match renamed.iter().find(|(c, _)| *c == code) {
            Some((_, name)) => Some(name.as_str()),
            None => glyph_name(code),
        };
        if name == Some("space") {
            return Ok(None);
        }
        if true_type {
            return self.true_type_outline(code, name, place).ok_or_else(missing);
        }
        let table = Table::parse(&self.data).ok_or_else(missing)?;
        let glyph = table.glyph_index_by_name(name.ok_or_else(missing)?).ok_or_else(missing)?;
        Ok(self.glyph_outline(false, glyph, place))
    }

    /// A letter by where it is in the font. Nothing for one without lines.
    fn glyph_outline(&self, true_type: bool, glyph: GlyphId, place: Matrix) -> Option<Path> {
        if true_type {
            let face = Face::parse(&self.data, 0).ok()?;
            let size = 1.0 / f64::from(face.units_per_em());
            let mut pen = Pen { path: PathBuilder::new(), place: Matrix([size, 0.0, 0.0, size, 0.0, 0.0]).then(place) };
            return face.outline_glyph(glyph, &mut pen).and_then(|_| pen.path.finish());
        }
        let table = Table::parse(&self.data)?;
        let m = table.matrix();
        let unit = Matrix([m.sx, m.ky, m.kx, m.sy, m.tx, m.ty].map(f64::from)).then(place);
        let mut pen = Pen { path: PathBuilder::new(), place: unit };
        table.outline(glyph, &mut pen).ok()?;
        pen.path.finish()
    }

    fn own_width(&self, code: u8, renamed: &[(u8, String)]) -> Option<f64> {
        let face = Face::parse(&self.data, 0).ok()?;
        let name = renamed.iter().find(|(c, _)| *c == code).map(|(_, name)| name.as_str()).or_else(|| glyph_name(code));
        let glyph = win_ansi(code).and_then(|c| face.glyph_index(c)).or_else(|| name.and_then(|name| face.glyph_index_by_name(name)))?;
        Some(f64::from(face.glyph_hor_advance(glyph)?) / f64::from(face.units_per_em()))
    }

    /// A TrueType letter is found by its character, by its name, or by its code the way
    /// symbol fonts and Mac fonts have it. Nothing for a letter without lines.
    fn true_type_outline(&self, code: u8, name: Option<&str>, place: Matrix) -> Option<Option<Path>> {
        let face = Face::parse(&self.data, 0).ok()?;
        let by_char = win_ansi(code).and_then(|c| face.glyph_index(c));
        let by_name = || name.and_then(|name| face.glyph_index_by_name(name));
        let by_code = || {
            let tables = face.tables().cmap?.subtables;
            let symbol = |sub: ttf_parser::cmap::Subtable| match (sub.platform_id, sub.encoding_id) {
                (ttf_parser::PlatformId::Windows, 0) => sub.glyph_index(0xF000 + u32::from(code)).or_else(|| sub.glyph_index(u32::from(code))),
                (ttf_parser::PlatformId::Macintosh, 0) => sub.glyph_index(u32::from(code)),
                _ => None,
            };
            tables.into_iter().find_map(symbol)
        };
        let glyph: GlyphId = by_char.or_else(by_name).or_else(by_code)?;
        Some(self.glyph_outline(true, glyph, place))
    }
}

struct Pen {
    path: PathBuilder,
    place: Matrix,
}

impl Pen {
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        let (x, y) = self.place.apply(f64::from(x), f64::from(y));
        (x as f32, y as f32)
    }
}

impl OutlineBuilder for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.at(x, y);
        self.path.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.at(x, y);
        self.path.line_to(x, y);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        let ((a, b), (x, y)) = (self.at(a, b), self.at(x, y));
        self.path.quad_to(a, b, x, y);
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        let ((a, b), (c, d), (x, y)) = (self.at(a, b), self.at(c, d), self.at(x, y));
        self.path.cubic_to(a, b, c, d, x, y);
    }
    fn close(&mut self) {
        self.path.close();
    }
}

/// The font Windows has for one of the common fonts a PDF may leave out, like Helvetica,
/// which Arial has the same letters as.
fn system_font(name: &str) -> Option<Vec<u8>> {
    let name = name.rsplit('+').next().unwrap_or(name).to_ascii_lowercase();
    let family = match () {
        () if name.starts_with("helvetica") || name.starts_with("arial") => "arial",
        () if name.starts_with("times") => "times",
        () if name.starts_with("courier") => "cour",
        () if name.starts_with("symbol") => "symbol",
        () => return None,
    };
    let bold = name.contains("bold") || name.contains("black");
    let italic = name.contains("italic") || name.contains("oblique");
    let style = match (family, bold, italic) {
        ("symbol", ..) | (_, false, false) => "",
        (_, true, false) => "bd",
        (_, false, true) => "i",
        (_, true, true) => "bi",
    };
    let windows = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    std::fs::read(format!(r"{windows}\Fonts\{family}{style}.ttf")).ok()
}

/// The character of a code in the Windows character set.
fn win_ansi(code: u8) -> Option<char> {
    const LOW: [u16; 32] = [
        0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0, 0x017D, 0, 0,
        0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
    ];
    match code {
        0x80..=0x9F => char::from_u32(u32::from(LOW[usize::from(code - 0x80)])).filter(|&c| c != '\0'),
        32.. => Some(char::from(code)),
        _ => None,
    }
}

/// The standard name of a letter from 32 to 126.
pub fn ascii_name(code: u8) -> Option<&'static str> {
    (32..=126).contains(&code).then(|| glyph_name(code)).flatten()
}

/// Standard glyph names for the Windows character set.
fn glyph_name(code: u8) -> Option<&'static str> {
    const ASCII: &str = "space exclam quotedbl numbersign dollar percent ampersand quotesingle parenleft \
        parenright asterisk plus comma hyphen period slash zero one two three four five six seven eight nine \
        colon semicolon less equal greater question at A B C D E F G H I J K L M N O P Q R S T U V W X Y Z \
        bracketleft backslash bracketright asciicircum underscore grave a b c d e f g h i j k l m n o p q r s \
        t u v w x y z braceleft bar braceright asciitilde";
    const HIGH: &str = "space exclamdown cent sterling currency yen brokenbar section dieresis copyright \
        ordfeminine guillemotleft logicalnot hyphen registered macron degree plusminus twosuperior \
        threesuperior acute mu paragraph periodcentered cedilla onesuperior ordmasculine guillemotright \
        onequarter onehalf threequarters questiondown Agrave Aacute Acircumflex Atilde Adieresis Aring AE \
        Ccedilla Egrave Eacute Ecircumflex Edieresis Igrave Iacute Icircumflex Idieresis Eth Ntilde Ograve \
        Oacute Ocircumflex Otilde Odieresis multiply Oslash Ugrave Uacute Ucircumflex Udieresis Yacute Thorn \
        germandbls agrave aacute acircumflex atilde adieresis aring ae ccedilla egrave eacute ecircumflex \
        edieresis igrave iacute icircumflex idieresis eth ntilde ograve oacute ocircumflex otilde odieresis \
        divide oslash ugrave uacute ucircumflex udieresis yacute thorn ydieresis";
    match code {
        32..=126 => ASCII.split_whitespace().nth(usize::from(code) - 32),
        145 => Some("quoteleft"),
        146 => Some("quoteright"),
        147 => Some("quotedblleft"),
        148 => Some("quotedblright"),
        149 => Some("bullet"),
        150 => Some("endash"),
        151 => Some("emdash"),
        160.. => HIGH.split_whitespace().nth(usize::from(code) - 160),
        _ => None,
    }
}

#[cfg(test)]
pub mod tests {
    use super::glyph_name;
    use lopdf::{Dictionary, Document, Object, Stream, dictionary};

    /// Arial as a font in this PDF.
    pub fn embedded(doc: &mut Document) -> lopdf::ObjectId {
        let windows = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let arial = std::fs::read(format!(r"{windows}\Fonts\arial.ttf")).expect("Windows has Arial");
        let file = doc.add_object(Stream::new(Dictionary::new(), arial));
        let about = doc.add_object(dictionary! { "Type" => "FontDescriptor", "FontName" => "ArialMT", "FontFile2" => file });
        let widths = Object::Array((32..=126).map(|_| 600.into()).collect());
        doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "TrueType", "BaseFont" => "ArialMT", "Encoding" => "WinAnsiEncoding",
            "FirstChar" => 32, "LastChar" => 126, "Widths" => widths, "FontDescriptor" => about,
        })
    }

    #[test]
    fn glyph_names_line_up() {
        let names = [
            (b'0', "zero"),
            (b'A', "A"),
            (b'a', "a"),
            (b'~', "asciitilde"),
            (0xC5, "Aring"),
            (0xE6, "ae"),
            (0xF8, "oslash"),
            (0xFF, "ydieresis"),
        ];
        for (code, name) in names {
            assert_eq!(glyph_name(code), Some(name));
        }
    }
}
