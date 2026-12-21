//! The fonts Illustrator puts inside an EPS file, so that its text can be drawn as shapes.
//!
//! Illustrator writes each font as a Type 1 font: every letter is a short, lightly
//! scrambled list of drawing steps, written out in hex. Only the letters that the text
//! uses are in the file, and more are added further down when later text needs them.

use std::collections::HashMap;

/// One step of the outline of a letter, in the units of the font (1000 to the letter height).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Move(f64, f64),
    Line(f64, f64),
    Curve(f64, f64, f64, f64, f64, f64),
    Close,
}

#[derive(Clone, Debug)]
pub struct Letter {
    pub steps: Vec<Step>,
    /// How far the next letter starts, in the units of the font.
    pub width: f64,
}

#[derive(Default)]
pub struct Font {
    subrs: HashMap<usize, Vec<u8>>,
    letters: HashMap<String, Vec<u8>>,
    /// The scrambled bytes at the start of every letter, usually 4.
    skip: usize,
    pub scale: f64,
}

impl Font {
    /// Reads a font, or the letters added to one, from what Illustrator wrote. Returns
    /// whether anything could be read.
    pub fn add(&mut self, text: &str) -> bool {
        if self.scale == 0.0 {
            self.scale = 0.001;
            self.skip = 4;
        }
        if let Some(at) = text.find("/lenIV")
            && let Some(n) = text[at + 6..].split_whitespace().next().and_then(|v| v.parse::<i64>().ok())
        {
            // -1 means the letters aren't scrambled at all.
            self.skip = usize::try_from(n).unwrap_or(0);
        }
        if let Some(at) = text.find("/FontMatrix") {
            let rest = &text[at + 11..];
            let inside = rest.trim_start().strip_prefix('[').and_then(|r| r.split(']').next());
            if let Some(first) = inside.and_then(|v| v.split_whitespace().next()).and_then(|v| v.parse::<f64>().ok())
                && first > 0.0
            {
                self.scale = first;
            }
        }
        let before = self.letters.len() + self.subrs.len();
        let letters_from = text.find("/CharStrings").unwrap_or(usize::MAX);
        let mut at = 0;
        while let Some(found) = text[at..].find('<') {
            let open = at + found;
            let Some(length) = text[open..].find('>') else { break };
            let close = open + length;
            at = close + 1;
            let Some(data) = from_hex(&text[open + 1..close]) else { continue };
            // What comes before it says what it is: `dup 3 <…>` for a subroutine, `/A <…>` for a letter.
            let head = text[..open].trim_end();
            let last = head.rsplit(|c: char| c.is_whitespace()).next().unwrap_or("");
            if let Some(name) = last.strip_prefix('/') {
                if open > letters_from {
                    self.letters.insert(name.to_owned(), data);
                }
            } else if let Ok(number) = last.parse::<usize>() {
                let word_before = head[..head.len() - last.len()].trim_end();
                if word_before.ends_with("dup") {
                    self.subrs.insert(number, data);
                }
            }
        }
        self.letters.len() + self.subrs.len() > before
    }

    pub fn has(&self, name: &str) -> bool {
        self.letters.contains_key(name)
    }

    /// The outline of a letter, if it can be read.
    pub fn letter(&self, name: &str) -> Option<Letter> {
        let mut run = Run { font: self, steps: Vec::new(), stack: Vec::new(), others: Vec::new(), at: (0.0, 0.0), width: 0.0, flex: None, open: false, depth: 0 };
        run.letter(name, (0.0, 0.0))?;
        if run.open {
            run.steps.push(Step::Close);
        }
        Some(Letter { steps: run.steps, width: run.width })
    }

    fn unscrambled(&self, data: &[u8]) -> Vec<u8> {
        let mut key: u16 = 4330;
        let plain = data.iter().map(|&c| {
            let p = c ^ (key >> 8) as u8;
            key = (u16::from(c).wrapping_add(key)).wrapping_mul(52845).wrapping_add(22719);
            p
        });
        plain.skip(self.skip).collect()
    }
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if digits.is_empty() || !digits.len().is_multiple_of(2) {
        return None;
    }
    digits.chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect()
}

struct Run<'f> {
    font: &'f Font,
    steps: Vec<Step>,
    stack: Vec<f64>,
    /// What the font's helper routines hand back.
    others: Vec<f64>,
    at: (f64, f64),
    width: f64,
    /// The points of a curve that is drawn flat at small sizes, while they are collected.
    flex: Option<Vec<(f64, f64)>>,
    open: bool,
    depth: usize,
}

impl Run<'_> {
    fn letter(&mut self, name: &str, offset: (f64, f64)) -> Option<()> {
        let data = self.font.unscrambled(self.font.letters.get(name)?);
        self.at = offset;
        self.run(&data, offset)?;
        Some(())
    }

    fn move_to(&mut self, x: f64, y: f64) {
        self.at = (x, y);
        if let Some(points) = &mut self.flex {
            points.push((x, y));
            return;
        }
        if self.open {
            self.steps.push(Step::Close);
        }
        self.steps.push(Step::Move(x, y));
        self.open = true;
    }

    fn line_to(&mut self, x: f64, y: f64) {
        self.at = (x, y);
        self.steps.push(Step::Line(x, y));
    }

    fn curve(&mut self, d: [f64; 6]) {
        let (x0, y0) = self.at;
        let (x1, y1) = (x0 + d[0], y0 + d[1]);
        let (x2, y2) = (x1 + d[2], y1 + d[3]);
        let (x3, y3) = (x2 + d[4], y2 + d[5]);
        self.at = (x3, y3);
        self.steps.push(Step::Curve(x1, y1, x2, y2, x3, y3));
    }

    /// Runs the drawing steps of a letter or of a subroutine. `None` if they can't be read.
    fn run(&mut self, code: &[u8], base: (f64, f64)) -> Option<bool> {
        self.depth += 1;
        if self.depth > 20 {
            return None;
        }
        let mut i = 0;
        while i < code.len() {
            let v = code[i];
            i += 1;
            match v {
                32..=246 => self.stack.push(f64::from(v) - 139.0),
                247..=250 => {
                    let w = *code.get(i)?;
                    i += 1;
                    self.stack.push((f64::from(v) - 247.0) * 256.0 + f64::from(w) + 108.0);
                }
                251..=254 => {
                    let w = *code.get(i)?;
                    i += 1;
                    self.stack.push(-(f64::from(v) - 251.0) * 256.0 - f64::from(w) - 108.0);
                }
                255 => {
                    let n = i32::from_be_bytes(code.get(i..i + 4)?.try_into().ok()?);
                    i += 4;
                    self.stack.push(f64::from(n));
                }
                // Hints, which only matter for screens.
                1 | 3 => self.stack.clear(),
                4 => {
                    let dy = self.stack.pop()?;
                    self.move_to(self.at.0, self.at.1 + dy);
                    self.stack.clear();
                }
                5 => {
                    let [dx, dy] = self.args()?;
                    self.line_to(self.at.0 + dx, self.at.1 + dy);
                }
                6 => {
                    let [dx] = self.args()?;
                    self.line_to(self.at.0 + dx, self.at.1);
                }
                7 => {
                    let [dy] = self.args()?;
                    self.line_to(self.at.0, self.at.1 + dy);
                }
                8 => {
                    let d: [f64; 6] = self.args()?;
                    self.curve(d);
                }
                9 => {
                    if self.open {
                        self.steps.push(Step::Close);
                        self.open = false;
                    }
                    self.stack.clear();
                }
                10 => {
                    let number = self.stack.pop()? as usize;
                    let sub = self.font.unscrambled(self.font.subrs.get(&number)?);
                    if self.run(&sub, base)? {
                        self.depth -= 1;
                        return Some(true);
                    }
                }
                11 => {
                    self.depth -= 1;
                    return Some(false);
                }
                13 => {
                    let [side, width] = self.args()?;
                    self.width = width;
                    self.at = (base.0 + side, base.1);
                }
                14 => {
                    self.stack.clear();
                    self.depth -= 1;
                    return Some(true);
                }
                21 => {
                    let [dx, dy] = self.args()?;
                    self.move_to(self.at.0 + dx, self.at.1 + dy);
                }
                22 => {
                    let [dx] = self.args()?;
                    self.move_to(self.at.0 + dx, self.at.1);
                }
                30 => {
                    let [dy1, dx2, dy2, dx3] = self.args()?;
                    self.curve([0.0, dy1, dx2, dy2, dx3, 0.0]);
                }
                31 => {
                    let [dx1, dx2, dy2, dy3] = self.args()?;
                    self.curve([dx1, 0.0, dx2, dy2, 0.0, dy3]);
                }
                12 => {
                    let w = *code.get(i)?;
                    i += 1;
                    match w {
                        0..=2 => self.stack.clear(),
                        6 => {
                            // An accented letter: a letter with an accent on top.
                            let [asb, adx, ady, bchar, achar] = self.args()?;
                            let base_name = standard_name(bchar as u8)?;
                            let accent_name = standard_name(achar as u8)?;
                            let width = self.width;
                            let side = self.at.0 - base.0;
                            self.letter(base_name, base)?;
                            if self.open {
                                self.steps.push(Step::Close);
                                self.open = false;
                            }
                            self.letter(accent_name, (base.0 + adx + side - asb, base.1 + ady))?;
                            self.width = width;
                            self.depth -= 1;
                            return Some(true);
                        }
                        7 => {
                            let [side_x, side_y, width, _] = self.args()?;
                            self.width = width;
                            self.at = (base.0 + side_x, base.1 + side_y);
                        }
                        12 => {
                            let b = self.stack.pop()?;
                            let a = self.stack.pop()?;
                            self.stack.push(if b == 0.0 { 0.0 } else { a / b });
                        }
                        16 => {
                            let which = self.stack.pop()? as i64;
                            let count = self.stack.pop()? as usize;
                            let from = self.stack.len().checked_sub(count)?;
                            let given: Vec<f64> = self.stack.drain(from..).collect();
                            match which {
                                1 => self.flex = Some(Vec::new()),
                                2 => {}
                                0 => {
                                    let points = self.flex.take()?;
                                    // The first point is only where the curves are measured from.
                                    if points.len() >= 7 {
                                        let p = &points[1..7];
                                        self.steps.push(Step::Curve(p[0].0, p[0].1, p[1].0, p[1].1, p[2].0, p[2].1));
                                        self.steps.push(Step::Curve(p[3].0, p[3].1, p[4].0, p[4].1, p[5].0, p[5].1));
                                        self.at = p[5];
                                    }
                                    // Handed back as x then y.
                                    let (x, y) = (*given.get(1)?, *given.get(2)?);
                                    self.others = vec![y, x];
                                }
                                // Hint changes hand back the subroutine to call.
                                3 => self.others = vec![3.0],
                                // Others hand back what they were given, the first first.
                                _ => self.others = given.into_iter().rev().collect(),
                            }
                        }
                        17 => {
                            let value = self.others.pop().unwrap_or(0.0);
                            self.stack.push(value);
                        }
                        33 => {
                            let [x, y] = self.args()?;
                            self.at = (x, y);
                        }
                        _ => self.stack.clear(),
                    }
                }
                _ => self.stack.clear(),
            }
        }
        self.depth -= 1;
        Some(false)
    }

    /// The numbers a step takes, from the bottom of the stack, which is then cleared.
    fn args<const N: usize>(&mut self) -> Option<[f64; N]> {
        let from = self.stack.len().checked_sub(N)?;
        let values: [f64; N] = self.stack[from..].try_into().ok()?;
        self.stack.clear();
        Some(values)
    }
}

/// The names of Adobe's standard letter order, which accented letters are made from.
fn standard_name(code: u8) -> Option<&'static str> {
    const ACCENTS: [&str; 15] =
        ["grave", "acute", "circumflex", "tilde", "macron", "breve", "dotaccent", "dieresis", "", "ring", "cedilla", "", "hungarumlaut", "ogonek", "caron"];
    match code {
        39 => Some("quoteright"),
        96 => Some("quoteleft"),
        65..=90 | 97..=122 => crate::font::ascii_name(code),
        193..=207 => ACCENTS.get(usize::from(code - 193)).copied().filter(|name| !name.is_empty()),
        245 => Some("dotlessi"),
        _ => crate::font::ascii_name(code),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Scrambles drawing steps as a font has them, with four bytes in front.
    pub fn scrambled(plain: &[u8]) -> String {
        let mut key: u16 = 4330;
        let mut out = String::new();
        for &p in [0u8, 0, 0, 0].iter().chain(plain) {
            let c = p ^ (key >> 8) as u8;
            key = (u16::from(c).wrapping_add(key)).wrapping_mul(52845).wrapping_add(22719);
            out.push_str(&format!("{c:02X}"));
        }
        out
    }

    pub fn n(v: i32) -> u8 {
        (v + 139) as u8
    }

    #[test]
    fn a_square_letter_is_read() {
        // 50 600 hsbw, 0 0 rmoveto, 500 0 rlineto… a box 500 wide, 500 high.
        let mut steps = vec![n(50)];
        steps.extend([248, 236]); // 600
        steps.push(13);
        steps.extend([n(0), n(0), 21]);
        steps.extend([248, 136, 6]); // 500 hlineto
        steps.extend([248, 136, 7]); // 500 vlineto
        steps.extend([252, 136, 6]); // -500 hlineto
        steps.extend([9, 14]);
        let text = format!(
            "/Private 8 dict dup begin\n/Subrs 0 array\ndef\nput\ndup /CharStrings\n2 dict dup begin\n/O <{}> |-\nend put\n",
            scrambled(&steps)
        );
        let mut font = Font::default();
        assert!(font.add(&text));
        let letter = font.letter("O").unwrap();
        assert_eq!(letter.width, 600.0);
        assert_eq!(
            letter.steps,
            vec![Step::Move(50.0, 0.0), Step::Line(550.0, 0.0), Step::Line(550.0, 500.0), Step::Line(50.0, 500.0), Step::Close]
        );
        assert!(font.letter("P").is_none());
    }
}
