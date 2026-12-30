//! Opens a PDF without reading all of it.
//!
//! Illustrator keeps a copy of the whole document in its own format inside of a PDF, with
//! every picture as it was before it was made smaller. Such a file can be a gigabyte, of
//! which the page itself is only a small part. So only what the pages refer to is read.
//!
//! Anything unusual makes this give up, and the file is then read as a whole.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
};

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

/// What a page can do without: the data of other programs, and small pictures of it.
const LEFT_OUT: [&[u8]; 3] = [b"PieceInfo", b"Metadata", b"Thumb"];
/// How much is read at least, as what is next to it is often needed too.
const BLOCK: usize = 1 << 18;
/// Objects that aren't streams are not larger than this.
const LARGEST: usize = 1 << 24;
const DEEPEST: usize = 60;

/// The document with everything that its pages need.
pub fn open(file: &Path) -> Result<Document, String> {
    if crate::eps::is_eps(file) {
        return crate::eps::open(file);
    }
    is_readable(file)?;
    if let Some(doc) = Source::open(file).and_then(|mut source| source.document()) {
        return Ok(doc);
    }
    if is_postscript_ai(file) {
        // Its drawing may be the same as that of an EPS file from Illustrator.
        return crate::eps::open(file).map_err(|_| TOO_OLD.into());
    }
    Document::load(file).map_err(|e| format!("Can't read this PDF ({e})"))
}

const TOO_OLD: &str = "This Illustrator file is too old to read. Save it again in Illustrator, \
                       with Create PDF Compatible File ticked";

/// An Illustrator file saved without a PDF inside, as PostScript.
fn is_postscript_ai(file: &Path) -> bool {
    let is_ai = file.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("ai"));
    let mut start = [0; 1024];
    let read = if is_ai { std::fs::File::open(file).and_then(|mut f| std::io::Read::read(&mut f, &mut start)).unwrap_or(0) } else { 0 };
    is_ai && !start[..read].windows(5).any(|part| part == b"%PDF-") && crate::eps::is_postscript(&start[..read])
}

/// Older Illustrator files, and those saved without a PDF inside, can't be read, unless
/// they are PostScript.
fn is_readable(file: &Path) -> Result<(), String> {
    let is_ai = file.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("ai"));
    if !is_ai {
        return Ok(());
    }
    let mut start = [0; 1024];
    let read = std::fs::File::open(file).and_then(|mut f| std::io::Read::read(&mut f, &mut start)).unwrap_or(0);
    if !start[..read].windows(5).any(|part| part == b"%PDF-") && !crate::eps::is_postscript(&start[..read]) {
        return Err(TOO_OLD.into());
    }
    Ok(())
}

/// The size of the only page in points, if it has one page and can be read.
pub fn page_size(file: &Path) -> Option<[f64; 2]> {
    if crate::eps::is_eps(file) || !crate::image_file::is_pdf(file) {
        return None;
    }
    let mut source = Source::open(file)?;
    let root = source.read(source.root?)?;
    let mut id = root.as_dict().ok()?.get(b"Pages").ok()?.as_reference().ok()?;
    let mut edges = None;
    for _ in 0..DEEPEST {
        let node = source.read(id)?;
        let node = node.as_dict().ok()?;
        if let Ok(own) = node.get(b"MediaBox") {
            let own = own.as_reference().map_or(Some(own.clone()), |id| source.read(id))?;
            edges = Some(own.as_array().ok()?.iter().filter_map(crate::read::number).collect::<Vec<_>>());
        }
        let Ok(kids) = node.get(b"Kids") else {
            let [a, b, c, d] = edges?[..] else { return None };
            let unit = node.get(b"UserUnit").ok().and_then(crate::read::number).unwrap_or(1.0);
            return Some([(c - a).abs() * unit, (d - b).abs() * unit]);
        };
        let kids = kids.as_reference().map_or(Some(kids.clone()), |id| source.read(id))?;
        let [only] = &kids.as_array().ok()?[..] else { return None };
        id = only.as_reference().ok()?;
    }
    None
}

/// How many pages there are, if it can be read.
pub fn count_pages(file: &Path) -> Option<u32> {
    if crate::eps::is_eps(file) || is_postscript_ai(file) {
        return Some(1);
    }
    let count = Source::open(file).and_then(|mut source| {
        let root = source.read(source.root?)?;
        let pages = source.read(root.as_dict().ok()?.get(b"Pages").ok()?.as_reference().ok()?)?;
        u32::try_from(pages.as_dict().ok()?.get(b"Count").ok()?.as_i64().ok()?).ok()
    });
    count.or_else(|| Document::load_metadata(file).ok().map(|about| about.page_count))
}

/// Where an object is.
#[derive(Clone, Copy)]
enum Place {
    At(u64, u16),
    /// The stream it is in, and its position among the objects in that.
    Inside(u32, usize),
    Nowhere,
}

/// Objects that are packed together: where each starts, and all of them.
type Pack = Arc<(Vec<(u32, usize)>, Vec<u8>)>;

struct Source<F> {
    file: F,
    size: u64,
    version: String,
    /// The last part that was read, and where it starts.
    block: (u64, Vec<u8>),
    places: HashMap<u32, Place>,
    trailer: Dictionary,
    root: Option<ObjectId>,
    packs: HashMap<u32, Pack>,
}

impl Source<File> {
    fn open(file: &Path) -> Option<Self> {
        Self::open_from(File::open(file).ok()?)
    }
}

impl<F: Read + Seek> Source<F> {
    fn open_from(mut file: F) -> Option<Self> {
        let size = file.seek(SeekFrom::End(0)).ok()?;
        let mut source = Self {
            file,
            size,
            version: String::new(),
            block: (0, Vec::new()),
            places: HashMap::new(),
            trailer: Dictionary::new(),
            root: None,
            packs: HashMap::new(),
        };
        let start = source.bytes(0, 16)?.strip_prefix(b"%PDF-")?;
        source.version = start.iter().map(|&b| char::from(b)).take_while(|c| c.is_ascii_digit() || *c == '.').collect();

        let end = size.saturating_sub(1024);
        let last = source.bytes(end, 1024)?;
        let at = last.windows(9).rposition(|w| w == b"startxref")? + 9;
        let mut next = Some(Text { all: last, at }.whole_number()?);
        let mut seen = HashSet::new();
        while let Some(at) = next {
            if !seen.insert(at) {
                return None;
            }
            next = source.table(at)?;
        }
        if source.trailer.has(b"Encrypt") {
            return None;
        }
        source.root = source.trailer.get(b"Root").ok()?.as_reference().ok();
        Some(source)
    }

    /// This much from a place in the file, or less at its end.
    fn bytes(&mut self, from: u64, count: usize) -> Option<&[u8]> {
        let count = count.min(usize::try_from(self.size.checked_sub(from)?).ok()?);
        let there = |(start, block): &(u64, Vec<u8>)| from >= *start && from + count as u64 <= start + block.len() as u64;
        if !there(&self.block) {
            // With some of what comes before it, as things are often read from the last one on.
            let start = from.saturating_sub(BLOCK as u64 / 4);
            self.block = (start, self.copy(start, (from - start) as usize + count.max(BLOCK))?);
        }
        let at = (from - self.block.0) as usize;
        self.block.1.get(at..at + count)
    }

    fn copy(&mut self, from: u64, count: usize) -> Option<Vec<u8>> {
        let count = count.min(usize::try_from(self.size.checked_sub(from)?).ok()?);
        let mut bytes = Vec::with_capacity(count);
        self.file.seek(SeekFrom::Start(from)).ok()?;
        self.file.by_ref().take(count as u64).read_to_end(&mut bytes).ok()?;
        (bytes.len() == count).then_some(bytes)
    }

    /// Reads something that starts at a place. It is tried with more of the file when there
    /// wasn't enough of it.
    fn parse<T>(&mut self, from: u64, read: impl Fn(&mut Text) -> Option<T>) -> Option<T> {
        let mut count = 4096;
        loop {
            let text = self.bytes(from, count)?;
            let is_all = text.len() < count;
            if let Some(found) = read(&mut Text { all: text, at: 0 }) {
                return Some(found);
            }
            if is_all || count >= LARGEST {
                return None;
            }
            count *= 8;
        }
    }

    /// Reads one of the lists of where everything is. Gives the place of the one before it.
    fn table(&mut self, at: u64) -> Option<Option<u64>> {
        let is_plain = self.parse(at, |text| Some(text.word(b"xref")))?;
        let (found, trailer) = if is_plain {
            self.parse(at, plain_table)?
        } else {
            let id = self.parse(at, |text| text.start_of_object())?;
            let Object::Stream(stream) = self.object_at(at, id)? else { return None };
            (packed_table(&stream)?, stream.dict)
        };
        if trailer.has(b"XRefStm") {
            return None;
        }
        // What comes first is newer.
        for (number, place) in found {
            self.places.entry(number).or_insert(place);
        }
        let before = match trailer.get(b"Prev") {
            Ok(before) => Some(u64::try_from(before.as_i64().ok()?).ok()?),
            Err(_) => None,
        };
        if self.trailer.is_empty() {
            self.trailer = trailer;
        }
        Some(before)
    }

    fn read(&mut self, id: ObjectId) -> Option<Object> {
        match *self.places.get(&id.0)? {
            Place::At(at, generation) if generation == id.1 => self.object_at(at, id),
            Place::Inside(pack, number) if id.1 == 0 => {
                let pack = self.pack(pack)?;
                let &(own, start) = pack.0.get(number)?;
                (own == id.0).then_some(())?;
                Text { all: &pack.1, at: start }.object(DEEPEST)
            }
            _ => None,
        }
    }

    fn object_at(&mut self, at: u64, id: ObjectId) -> Option<Object> {
        let (object, data) = self.parse(at, |text| {
            (text.start_of_object()? == id).then_some(())?;
            let object = text.object(DEEPEST)?;
            text.space();
            if matches!(object, Object::Dictionary(_)) && text.word(b"stream") {
                text.skip(b' ');
                // Only a line feed, or with a carriage return before it.
                text.skip_one(b'\r');
                text.skip_one(b'\n').then_some(())?;
                return Some((object, Some(text.at)));
            }
            text.word(b"endobj").then_some((object, None))
        })?;
        let (Object::Dictionary(dict), Some(data)) = (&object, data) else { return Some(object) };
        let length = match dict.get(b"Length").ok()? {
            Object::Reference(length) if *length != id => self.read(*length)?.as_i64().ok()?,
            length => length.as_i64().ok()?,
        };
        let (from, length) = (at + data as u64, usize::try_from(length).ok()?);
        let content = self.copy(from, length)?;
        let after = self.bytes(from + length as u64, 16)?;
        let Object::Dictionary(dict) = object else { return None };
        (content.len() == length && Text { all: after, at: 0 }.word_after_space(b"endstream")).then(|| Object::Stream(Stream::new(dict, content)))
    }

    fn pack(&mut self, number: u32) -> Option<Pack> {
        if let Some(pack) = self.packs.get(&number) {
            return Some(pack.clone());
        }
        let Place::At(..) = *self.places.get(&number)? else { return None };
        let Object::Stream(stream) = self.read((number, 0))? else { return None };
        let count = |key: &[u8]| usize::try_from(stream.dict.get(key).ok()?.as_i64().ok()?).ok();
        let (first, objects) = (count(b"First")?, count(b"N")?);
        let mut all = stream.get_plain_content().ok()?;
        // So that the last one is known to end there.
        all.push(b' ');
        let mut text = Text { all: &all, at: 0 };
        let starts = (0..objects).map(|_| Some((u32::try_from(text.whole_number()?).ok()?, text.whole_number()? as usize + first)));
        let starts = starts.collect::<Option<Vec<_>>>()?;
        let pack = Arc::new((starts, all));
        self.packs.insert(number, pack.clone());
        Some(pack)
    }

    /// Everything that can be reached from the start, without what pages can do without.
    fn document(&mut self) -> Option<Document> {
        let mut doc = Document::with_version(self.version.clone());
        let mut todo = Vec::new();
        let mut seen = HashSet::new();
        for key in [&b"Root"[..], b"Info", b"ID"] {
            if let Ok(value) = self.trailer.get(key) {
                let mut value = value.clone();
                needed(&mut value, &mut todo);
                doc.trailer.set(key, value);
            }
        }
        while let Some(id) = todo.pop() {
            let is_there = self.places.get(&id.0).is_some_and(|place| !matches!(place, Place::Nowhere));
            if !seen.insert(id) || !is_there {
                continue;
            }
            let mut object = self.read(id)?;
            needed(&mut object, &mut todo);
            doc.objects.insert(id, object);
        }
        doc.max_id = self.places.keys().copied().max()?;
        doc.trailer.set("Size", i64::from(doc.max_id) + 1);
        Some(doc)
    }
}

/// Takes out what is not needed, and adds what it refers to.
fn needed(object: &mut Object, todo: &mut Vec<ObjectId>) {
    match object {
        Object::Reference(id) => todo.push(*id),
        Object::Array(list) => list.iter_mut().for_each(|object| needed(object, todo)),
        Object::Dictionary(dict) | Object::Stream(Stream { dict, .. }) => {
            for key in LEFT_OUT {
                dict.remove(key);
            }
            dict.iter_mut().for_each(|(_, object)| needed(object, todo));
        }
        _ => {}
    }
}

fn plain_table(text: &mut Text) -> Option<(Vec<(u32, Place)>, Dictionary)> {
    text.word(b"xref").then_some(())?;
    let mut found = Vec::new();
    loop {
        text.space();
        if text.word(b"trailer") {
            let Object::Dictionary(trailer) = text.object(DEEPEST)? else { return None };
            return Some((found, trailer));
        }
        let (first, count) = (text.whole_number()?, text.whole_number()?);
        for number in first..first.checked_add(count)? {
            let (at, generation) = (text.whole_number()?, text.whole_number()?);
            text.space();
            let place = match text.next()? {
                b'n' => Place::At(at, u16::try_from(generation).ok()?),
                b'f' => Place::Nowhere,
                _ => return None,
            };
            found.push((u32::try_from(number).ok()?, place));
        }
    }
}

fn packed_table(stream: &Stream) -> Option<Vec<(u32, Place)>> {
    let numbers = |key: &[u8]| -> Option<Vec<usize>> {
        stream.dict.get(key).ok()?.as_array().ok()?.iter().map(|v| usize::try_from(v.as_i64().ok()?).ok()).collect()
    };
    let &[kind, second, third] = &numbers(b"W")?[..] else { return None };
    if kind > 1 || second > 8 || third > 8 || kind + second + third == 0 {
        return None;
    }
    let size = usize::try_from(stream.dict.get(b"Size").ok()?.as_i64().ok()?).ok()?;
    let parts = if stream.dict.has(b"Index") { numbers(b"Index")? } else { vec![0, size] };
    let all = stream.get_plain_content().ok()?;
    let mut rows = all.chunks_exact(kind + second + third);
    let mut found = Vec::new();
    for part in parts.chunks_exact(2) {
        for number in part[0]..part[0].checked_add(part[1])? {
            let row = rows.next()?;
            let value = |from: usize, count: usize| row[from..from + count].iter().fold(0_u64, |all, &b| all << 8 | u64::from(b));
            let (a, b) = (value(kind, second), value(kind + second, third));
            let place = match if kind == 0 { 1 } else { row[0] } {
                0 => Place::Nowhere,
                1 => Place::At(a, u16::try_from(b).ok()?),
                2 => Place::Inside(u32::try_from(a).ok()?, b as usize),
                _ => return None,
            };
            found.push((u32::try_from(number).ok()?, place));
        }
    }
    Some(found)
}

/// Reads what a PDF is written in. Everything gives nothing when it isn't there, or when the
/// text ends in the middle of it.
struct Text<'a> {
    all: &'a [u8],
    at: usize,
}

fn is_space(b: u8) -> bool {
    matches!(b, 0 | b'\t' | b'\n' | 12 | b'\r' | b' ')
}

fn is_special(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn hex(b: u8) -> Option<u8> {
    char::from(b).to_digit(16).map(|v| v as u8)
}

impl Text<'_> {
    fn peek(&self) -> Option<u8> {
        self.all.get(self.at).copied()
    }

    fn next(&mut self) -> Option<u8> {
        self.at += 1;
        self.all.get(self.at - 1).copied()
    }

    fn skip_one(&mut self, b: u8) -> bool {
        let is = self.peek() == Some(b);
        self.at += usize::from(is);
        is
    }

    fn skip(&mut self, b: u8) {
        while self.skip_one(b) {}
    }

    /// Goes on to what comes after spaces and comments.
    fn space(&mut self) {
        while let Some(b) = self.peek() {
            if b == b'%' {
                while self.peek().is_some_and(|b| b != b'\n' && b != b'\r') {
                    self.at += 1;
                }
            } else if is_space(b) {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    fn word(&mut self, word: &[u8]) -> bool {
        let is = self.all[self.at.min(self.all.len())..].starts_with(word);
        self.at += if is { word.len() } else { 0 };
        is
    }

    fn word_after_space(&mut self, word: &[u8]) -> bool {
        self.space();
        self.word(word)
    }

    fn whole_number(&mut self) -> Option<u64> {
        self.space();
        let digits = self.all[self.at..].iter().take_while(|b| b.is_ascii_digit()).count();
        // It could go on.
        (self.at + digits < self.all.len()).then_some(())?;
        let number = std::str::from_utf8(&self.all[self.at..self.at + digits]).ok()?.parse().ok()?;
        self.at += digits;
        Some(number)
    }

    fn start_of_object(&mut self) -> Option<ObjectId> {
        let id = (u32::try_from(self.whole_number()?).ok()?, u16::try_from(self.whole_number()?).ok()?);
        self.word_after_space(b"obj").then_some(id)
    }

    fn object(&mut self, depth: usize) -> Option<Object> {
        let depth = depth.checked_sub(1)?;
        self.space();
        match self.peek()? {
            b'/' => self.name().map(Object::Name),
            b'(' => self.string(),
            b'[' => {
                self.at += 1;
                let mut list = Vec::new();
                loop {
                    self.space();
                    if self.skip_one(b']') {
                        return Some(Object::Array(list));
                    }
                    list.push(self.object(depth)?);
                }
            }
            b'<' if self.all.get(self.at + 1)? == &b'<' => {
                self.at += 2;
                let mut dict = Dictionary::new();
                loop {
                    self.space();
                    if self.word(b">>") {
                        return Some(Object::Dictionary(dict));
                    }
                    let name = self.name()?;
                    dict.set(name, self.object(depth)?);
                }
            }
            b'<' => {
                self.at += 1;
                let mut digits = Vec::new();
                loop {
                    match self.next()? {
                        b'>' => break,
                        b if is_space(b) => {}
                        b => digits.push(hex(b)?),
                    }
                }
                let bytes = digits.chunks(2).map(|two| two[0] << 4 | two.get(1).unwrap_or(&0)).collect();
                Some(Object::String(bytes, StringFormat::Hexadecimal))
            }
            b'+' | b'-' | b'.' | b'0'..=b'9' => self.number(),
            _ => {
                let length = self.all[self.at..].iter().position(|&b| is_space(b) || is_special(b))?;
                let word = &self.all[self.at..self.at + length];
                self.at += length;
                match word {
                    b"true" => Some(Object::Boolean(true)),
                    b"false" => Some(Object::Boolean(false)),
                    b"null" => Some(Object::Null),
                    _ => None,
                }
            }
        }
    }

    /// A number, or a reference to an object, which starts with one.
    fn number(&mut self) -> Option<Object> {
        let length = self.all[self.at..].iter().position(|&b| is_space(b) || is_special(b) || b.is_ascii_alphabetic())?;
        let word = std::str::from_utf8(&self.all[self.at..self.at + length]).ok()?;
        self.at += length;
        if word.contains('.') {
            return word.parse().ok().map(Object::Real);
        }
        let number: i64 = word.parse().ok()?;
        let after = self.at;
        if let Ok(id) = u32::try_from(number)
            && word.as_bytes()[0].is_ascii_digit()
        {
            self.space();
            // The text may end here, and then it isn't known.
            if self.peek()?.is_ascii_digit() {
                let generation = self.whole_number()?;
                self.space();
                self.peek()?;
                if self.word(b"R") {
                    return Some(Object::Reference((id, u16::try_from(generation).ok()?)));
                }
            }
            self.at = after;
        }
        Some(Object::Integer(number))
    }

    fn name(&mut self) -> Option<Vec<u8>> {
        self.skip_one(b'/').then_some(())?;
        let mut name = Vec::new();
        loop {
            match self.peek()? {
                b'#' => {
                    self.at += 1;
                    name.push(hex(self.next()?)? << 4 | hex(self.next()?)?);
                }
                b if is_space(b) || is_special(b) => return Some(name),
                b => {
                    name.push(b);
                    self.at += 1;
                }
            }
        }
    }

    fn string(&mut self) -> Option<Object> {
        self.at += 1;
        let (mut text, mut open) = (Vec::new(), 0);
        loop {
            match self.next()? {
                b'(' => {
                    open += 1;
                    text.push(b'(');
                }
                b')' if open == 0 => return Some(Object::String(text, StringFormat::Literal)),
                b')' => {
                    open -= 1;
                    text.push(b')');
                }
                b'\r' => {
                    self.skip_one(b'\n');
                    text.push(b'\n');
                }
                b'\\' => match self.next()? {
                    b'n' => text.push(b'\n'),
                    b'r' => text.push(b'\r'),
                    b't' => text.push(b'\t'),
                    b'b' => text.push(8),
                    b'f' => text.push(12),
                    b'\n' => {}
                    b'\r' => {
                        self.skip_one(b'\n');
                    }
                    first @ b'0'..=b'7' => {
                        let mut value = u16::from(first - b'0');
                        for _ in 0..2 {
                            if let Some(digit @ b'0'..=b'7') = self.peek() {
                                value = value * 8 + u16::from(digit - b'0');
                                self.at += 1;
                            }
                        }
                        text.push(value as u8);
                    }
                    b => text.push(b),
                },
                b => text.push(b),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    fn document() -> Document {
        let mut doc = Document::with_version("1.5");
        let private = doc.add_object(Stream::new(Dictionary::new(), vec![7; 100_000]));
        let pages = doc.new_object_id();
        let kids: Vec<Object> = (0..3).map(|number| {
            let content = doc.add_object(Stream::new(Dictionary::new(), format!("0 0 {number} 9 re f").into_bytes()));
            let words = Object::string_literal("a (b) \\ \r\n \u{e9} endobj");
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages, "Contents" => content, "PieceInfo" => private, "Words" => words,
                "MediaBox" => vec![0.into(), Object::Real(-0.5), 100.into(), 80.into()],
                "Odd name#" => vec![Object::Null, true.into(), Object::String(vec![1, 2, 255], StringFormat::Hexadecimal)],
            }).into()
        }).collect();
        doc.objects.insert(pages, dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 3 }.into());
        let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", root);
        doc
    }

    /// Saves it in both ways there are, and gives the files.
    fn saved(name: &str) -> [(std::path::PathBuf, Vec<u8>); 2] {
        let (mut old, mut new) = (Vec::new(), Vec::new());
        document().save_to(&mut old).unwrap();
        document().save_modern(&mut new).unwrap();
        let mut number = 0;
        [old, new].map(|bytes| {
            number += 1;
            let file = std::env::temp_dir().join(format!("bleed-maker-{name}-{number}-{}.pdf", std::process::id()));
            std::fs::write(&file, &bytes).unwrap();
            (file, bytes)
        })
    }

    #[test]
    fn reads_the_same_as_when_all_is_read() {
        for (file, _) in saved("quick") {
            let quick = Source::open(&file).and_then(|mut source| source.document()).expect("nothing is unusual here");
            let mut full = Document::load(&file).unwrap();
            assert_eq!(count_pages(&file), Some(3));
            std::fs::remove_file(&file).unwrap();
            assert_eq!(quick.get_pages(), full.get_pages());
            for (id, object) in &quick.objects {
                let full = full.objects.get_mut(id).unwrap();
                needed(full, &mut Vec::new());
                assert_eq!(object, full);
            }
            // Only what the other program kept there is missing.
            assert!(quick.objects.values().all(|object| object.as_stream().is_ok_and(|s| s.content.len() < 1000) || object.as_stream().is_err()));
            assert_eq!(quick.objects.len(), 8);
        }
    }

    #[test]
    fn a_damaged_file_is_no_problem() {
        for (file, bytes) in saved("damaged") {
            for at in (0..bytes.len()).filter(|&at| at < 2000 || at + 3000 > bytes.len()) {
                let mut damaged = bytes.clone();
                damaged[at] = damaged[at].wrapping_add(at as u8 | 1);
                let mut source = Source::open_from(std::io::Cursor::new(damaged));
                let _ = source.as_mut().and_then(Source::document);
                let mut source = Source::open_from(std::io::Cursor::new(bytes[..at].to_vec()));
                let _ = source.as_mut().and_then(Source::document);
            }
            std::fs::remove_file(&file).unwrap();
        }
    }
}
