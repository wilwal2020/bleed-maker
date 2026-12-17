//! The small amount of live text on the sheets, like the job name in the margin.

use lopdf::{Dictionary, Document, Object};
use tiny_skia::{Path, PathBuilder};
use ttf_parser::{Face, GlyphId, OutlineBuilder, cff::Table};

use crate::read::{Matrix, Result, get, number, numbers, resolve, unsupported};

pub struct Font {
    data: Vec<u8>,
    /// A TrueType font, instead of a compact Type 1 one.
    true_type: bool,
    widths: Vec<f64>,
    first: usize,
    /// Glyph names the file sets itself, on top of the standard ones.
    renamed: Vec<(u8, String)>,
}

impl Font {
    pub fn load(doc: &Document, font: &Dictionary) -> Result<Self> {
        let other = || unsupported("live text in a font type other than Type 1 or TrueType");
        let true_type = match get(doc, font, b"Subtype").and_then(|o| o.as_name().ok()) {
            Some(b"Type1") => false,
            Some(b"TrueType") => true,
            _ => return Err(other()),
        };
        let file = get(doc, font, b"FontDescriptor")
            .and_then(|d| d.as_dict().ok())
            .and_then(|d| get(doc, d, if true_type { b"FontFile2" } else { b"FontFile3" }))
            .and_then(|f| f.as_stream().ok())
            .ok_or_else(other)?;
        let data = file.get_plain_content().map_err(|e| format!("Can't read a font in this PDF ({e})"))?;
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
        Ok(Self {
            data,
            true_type,
            widths: get(doc, font, b"Widths").map(|w| numbers(doc, w)).unwrap_or_default(),
            first: get(doc, font, b"FirstChar").and_then(number).unwrap_or(0.0) as usize,
            renamed,
        })
    }

    /// How far to move on after this letter, for text of size 1.
    pub fn width(&self, code: u8) -> f64 {
        let width = usize::from(code).checked_sub(self.first).and_then(|i| self.widths.get(i));
        width.copied().unwrap_or(0.0) / 1000.0
    }

    /// The letter's shape, or nothing for a space.
    pub fn outline(&self, code: u8, place: Matrix) -> Result<Option<Path>> {
        let missing = || unsupported(&format!("a letter that is missing from its font (code {code})"));
        let name = match self.renamed.iter().find(|(c, _)| *c == code) {
            Some((_, name)) => Some(name.as_str()),
            None => glyph_name(code),
        };
        if name == Some("space") {
            return Ok(None);
        }
        if self.true_type {
            return self.true_type_outline(code, name, place).ok_or_else(missing);
        }
        let table = Table::parse(&self.data).ok_or_else(missing)?;
        let glyph = table.glyph_index_by_name(name.ok_or_else(missing)?).ok_or_else(missing)?;
        let unit = Matrix([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]).then(place);
        let mut pen = Pen { path: PathBuilder::new(), place: unit };
        table.outline(glyph, &mut pen).map_err(|_| missing())?;
        Ok(pen.path.finish())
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
        let size = 1.0 / f64::from(face.units_per_em());
        let mut pen = Pen { path: PathBuilder::new(), place: Matrix([size, 0.0, 0.0, size, 0.0, 0.0]).then(place) };
        Some(face.outline_glyph(glyph, &mut pen).and_then(|_| pen.path.finish()))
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
mod tests {
    use super::glyph_name;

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
