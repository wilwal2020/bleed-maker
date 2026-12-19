//! EPS files from Illustrator, read as a PDF page.
//!
//! Illustrator writes the drawing in an EPS with a few short names for the plain
//! PostScript commands, such as `mo` for moveto and `f` for fill, which it defines at the
//! start of the file. Those are the same as the commands of a PDF page, so the drawing is
//! turned into one. Anything else, such as pictures or gradients, can't be read.

use std::path::Path;

use lopdf::{Document, Object, Stream, dictionary};

use crate::read::unsupported;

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
    let content = translate(&without_injections(body))?;

    let mut doc = Document::with_version("1.4");
    let pages = doc.new_object_id();
    let contents = doc.add_object(Stream::new(dictionary! {}, content));
    let edges: Vec<Object> = edges.iter().map(|&v| Object::Real(v)).collect();
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => edges, "Contents" => contents, "Resources" => dictionary! {},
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
    Other,
}

/// The drawing as the commands of a PDF page.
fn translate(body: &str) -> Result<Vec<u8>, String> {
    let mut out = String::new();
    let mut stack: Vec<Value> = Vec::new();
    let mut lists: Vec<Vec<Value>> = Vec::new();
    let damaged = |what: &str| format!("Can't read this EPS file (damaged \"{what}\" command)");
    let mut words = Words { text: body.as_bytes(), at: 0 };
    while let Some(word) = words.next() {
        let value = match word {
            Word::Number(v) => Value::Number(v),
            Word::Name | Word::Text | Word::Procedure => Value::Other,
            Word::Command("[") => {
                lists.push(std::mem::take(&mut stack));
                continue;
            }
            Word::Command("]") => {
                let list = std::mem::replace(&mut stack, lists.pop().ok_or_else(|| damaged("]"))?);
                Value::List(list)
            }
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
                let mut put = |values: &[f64], op: &str| {
                    for v in values {
                        out.push_str(&format!("{v} "));
                    }
                    out.push_str(op);
                    out.push('\n');
                };
                match command {
                    "mo" | "moveto" => put(&numbers(2)?, "m"),
                    "li" | "lineto" => put(&numbers(2)?, "l"),
                    "cv" | "curveto" => put(&numbers(6)?, "c"),
                    "cp" | "closepath" => put(&[], "h"),
                    "np" | "newpath" => {}
                    "f" | "fill" => put(&[], "f"),
                    "ef" | "eofill" => put(&[], "f*"),
                    "@" | "stroke" => put(&[], "S"),
                    "clp" => put(&[], "W n"),
                    "eclp" => put(&[], "W* n"),
                    "gsave" | "pgsv" => put(&[], "q"),
                    "grestore" | "pgrs" => put(&[], "Q"),
                    "cmyk" | "setcmykcolor" => {
                        let ink = numbers(4)?;
                        put(&ink, "k");
                        put(&ink, "K");
                    }
                    "gry" | "setgray" => {
                        let gray = numbers(1)?;
                        put(&gray, "g");
                        put(&gray, "G");
                    }
                    "rgb" | "setrgbcolor" => {
                        let colour = numbers(3)?;
                        put(&colour, "rg");
                        put(&colour, "RG");
                    }
                    "lw" | "setlinewidth" => put(&numbers(1)?, "w"),
                    "lc" | "setlinecap" => put(&numbers(1)?, "J"),
                    "lj" | "setlinejoin" => put(&numbers(1)?, "j"),
                    "ml" | "setmiterlimit" => put(&numbers(1)?, "M"),
                    "scale" => {
                        let [x, y] = numbers(2)?[..] else { return Err(damaged(command)) };
                        put(&[x, 0.0, 0.0, y, 0.0, 0.0], "cm");
                    }
                    "translate" => {
                        let [x, y] = numbers(2)?[..] else { return Err(damaged(command)) };
                        put(&[1.0, 0.0, 0.0, 1.0, x, y], "cm");
                    }
                    "ct" | "concat" => {
                        let Some(Value::List(list)) = stack.pop() else { return Err(damaged(command)) };
                        let matrix: Vec<f64> = list.iter().filter_map(|v| if let Value::Number(v) = v { Some(*v) } else { None }).collect();
                        if matrix.len() != 6 {
                            return Err(damaged(command));
                        }
                        put(&matrix, "cm");
                    }
                    // Overprinting, and how lines are fitted to the pixels of a screen.
                    "sop" | "sadj" => drop(stack.pop()),
                    // The kind of colour that is used, which is always written out as well.
                    "add_res" => {
                        stack.truncate(stack.len().saturating_sub(3));
                    }
                    "dsh" | "setdash" => return Err(unsupported("dashed lines")),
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
    Ok(out.into_bytes())
}

enum Word<'t> {
    Number(f64),
    Name,
    Text,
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
            b'(' => {
                let mut depth = 0;
                while self.at < text.len() {
                    match text[self.at] {
                        b'\\' => self.at += 1,
                        b'(' => depth += 1,
                        b')' => {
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
                return Some(Word::Text);
            }
            b'<' => {
                while self.at < text.len() && text[self.at] != b'>' {
                    self.at += 1;
                }
                self.at = (self.at + 1).min(text.len());
                while self.at < text.len() && text[self.at] == b'>' {
                    self.at += 1;
                }
                return Some(Word::Text);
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
        if word.starts_with('/') {
            return Some(Word::Name);
        }
        match word.parse::<f64>() {
            Ok(v) => Some(Word::Number(v)),
            Err(_) => Some(Word::Command(word)),
        }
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
}
