//! Takes mails apart: what is attached to them, and pictures in their text. Mails come as
//! .eml files, from most mail programs, or as .msg files from Outlook.

use std::path::Path;

use base64::Engine;

/// Something in a mail.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub name: String,
    pub bytes: Vec<u8>,
    /// A picture in the text, like a signature, instead of an attachment.
    pub inline: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Mail {
    pub subject: String,
    pub from: String,
    pub date: String,
    /// What is written in it, also in mails that were sent along.
    pub text: String,
    pub parts: Vec<Part>,
}

/// The text of a mail, as plain text and as a web page.
#[derive(Default)]
struct Texts {
    plain: String,
    html: String,
}

impl Texts {
    fn add(own: &mut String, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            if !own.is_empty() {
                own.push_str("\n\n");
            }
            own.push_str(text);
        }
    }

    fn text(self) -> String {
        if self.plain.trim().is_empty() { without_tags(&self.html) } else { self.plain }
    }
}

/// The words of a web page, a line for each paragraph.
pub fn without_tags(html: &str) -> String {
    // What is in these isn't text.
    let mut out = html.to_owned();
    for skipped in ["style", "script", "head"] {
        let mut kept = String::new();
        let mut from = out.as_str();
        while let Some(start) = from.to_ascii_lowercase().find(&format!("<{skipped}")) {
            kept.push_str(&from[..start]);
            let end = from.to_ascii_lowercase()[start..].find(&format!("</{skipped}>")).map(|end| start + end + skipped.len() + 3);
            from = end.map_or("", |end| &from[end..]);
        }
        kept.push_str(from);
        out = kept;
    }
    let mut text = String::new();
    let mut in_tag = false;
    let mut tag = String::new();
    for c in out.chars() {
        match c {
            '<' => (in_tag, tag) = (true, String::new()),
            '>' if in_tag => {
                in_tag = false;
                let name = tag.trim_start_matches('/').split([' ', '/']).next().unwrap_or("").to_ascii_lowercase();
                if ["br", "p", "div", "tr", "li", "h1", "h2", "h3", "table", "blockquote"].contains(&name.as_str()) {
                    text.push('\n');
                }
            }
            c if in_tag => tag.push(c),
            c => text.push(c),
        }
    }
    let text = text.replace("&nbsp;", " ").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"");
    let text = text.replace("&aring;", "å").replace("&oslash;", "ø").replace("&aelig;", "æ").replace("&Aring;", "Å").replace("&Oslash;", "Ø").replace("&AElig;", "Æ");
    // Without empty lines one after another.
    let mut lines: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim) {
        if !(line.is_empty() && lines.last().is_none_or(|last| last.is_empty())) {
            lines.push(line);
        }
    }
    lines.join("\n").trim().to_owned()
}

pub fn is_mail(file: &Path) -> bool {
    file.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("eml") || kind.eq_ignore_ascii_case("msg"))
}

/// Mails in mails are only looked into this far.
const DEEPEST: usize = 8;

pub fn read(file: &Path) -> Result<Mail, String> {
    let bytes = std::fs::read(file).map_err(|why| format!("Couldn't read the mail: {why}"))?;
    let mut mail = Mail::default();
    if bytes.starts_with(&compound::SIGNATURE) {
        let file = compound::File::new(&bytes).ok_or("This Outlook mail couldn't be read")?;
        outlook(&file, 0, &mut mail, 0);
    } else {
        let (headers, _) = split_entity(&bytes);
        mail.subject = header(&headers, "subject").map(decode_words).unwrap_or_default();
        mail.from = header(&headers, "from").map(decode_words).unwrap_or_default();
        mail.date = header(&headers, "date").map(decode_words).unwrap_or_default();
        let mut texts = Texts::default();
        entity(&bytes, &mut mail.parts, &mut texts, 0);
        mail.text = texts.text();
    }
    name_without_clashes(&mut mail.parts);
    Ok(mail)
}

/// Two parts with the same name would be the same file.
fn name_without_clashes(parts: &mut [Part]) {
    let mut seen = std::collections::HashSet::new();
    for part in parts {
        let name = std::mem::take(&mut part.name);
        let (stem, ending) = match name.rsplit_once('.') {
            Some((stem, ending)) if !stem.is_empty() => (stem.to_owned(), format!(".{ending}")),
            _ => (name.clone(), String::new()),
        };
        part.name = (1..)
            .map(|number| if number == 1 { name.clone() } else { format!("{stem} {number}{ending}") })
            .find(|name| seen.insert(name.to_lowercase()))
            .expect("there is always a free number");
    }
}

/// A name that fits in a folder, with an ending that goes with its kind when it has none.
fn file_name(name: &str, kind: &str, count: usize) -> String {
    let name: String = name.rsplit(['\\', '/']).next().unwrap_or_default().chars().filter(|&c| crate::settings::fits_in_name(c)).collect();
    let name = name.trim_matches([' ', '.']).to_owned();
    let ending = match kind.to_ascii_lowercase().as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" | "image/pjpeg" => "jpg",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "image/tiff" => "tif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/heic" => "heic",
        "application/pdf" => "pdf",
        "application/postscript" | "application/illustrator" => "ai",
        "message/rfc822" => "eml",
        _ => "",
    };
    match () {
        () if name.is_empty() && ending.is_empty() => format!("Attachment {count}"),
        () if name.is_empty() => format!("Picture {count}.{ending}"),
        () if !name.contains('.') && !ending.is_empty() => format!("{name}.{ending}"),
        () => name,
    }
}

// ---------------------------------------------------------------- MIME mails

/// The lines at the top, joined where they go on, and what comes after them.
fn split_entity(raw: &[u8]) -> (Vec<(String, String)>, &[u8]) {
    let end = (0..raw.len()).find(|&at| raw[at..].starts_with(b"\r\n\r\n") || raw[at..].starts_with(b"\n\n"));
    let (top, body) = match end {
        Some(at) => (&raw[..at], &raw[at + if raw[at..].starts_with(b"\r\n") { 4 } else { 2 }..]),
        None => (raw, &raw[raw.len()..]),
    };
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in String::from_utf8_lossy(top).lines() {
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = headers.last_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
        } else if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    (headers, body)
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(found, _)| found == name).map(|(_, value)| value.as_str())
}

/// The first word of a header, and what is given after it, like `name="logo.png"`.
fn with_details(value: &str) -> (String, Vec<(String, String)>) {
    let mut pieces = Vec::new();
    let (mut piece, mut quoted) = (String::new(), false);
    for c in value.chars() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => pieces.push(std::mem::take(&mut piece)),
            _ => piece.push(c),
        }
    }
    pieces.push(piece);
    let first = pieces.remove(0).trim().to_ascii_lowercase();
    let details = pieces
        .iter()
        .filter_map(|piece| piece.split_once('='))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    (first, details)
}

/// A detail, also when it is split up or written in another way (RFC 2231).
fn detail(details: &[(String, String)], name: &str) -> Option<String> {
    if let Some((_, value)) = details.iter().find(|(found, _)| found == name) {
        return Some(decode_words(value));
    }
    let star = format!("{name}*");
    let mut pieces: Vec<(usize, bool, &str)> = details
        .iter()
        .filter_map(|(found, value)| {
            let rest = found.strip_prefix(&star[..name.len()])?.strip_prefix('*')?;
            let (rest, encoded) = rest.strip_suffix('*').map_or((rest, false), |rest| (rest, true));
            match rest {
                "" => Some((0, true, value.as_str())),
                number => Some((number.parse().ok()?, encoded, value.as_str())),
            }
        })
        .collect();
    if pieces.is_empty() {
        return None;
    }
    pieces.sort_by_key(|(at, ..)| *at);
    let mut bytes = Vec::new();
    let mut utf8 = true;
    for (at, encoded, value) in pieces {
        let value = if at == 0 && encoded {
            // charset'language'text
            let mut parts = value.splitn(3, '\'');
            let charset = parts.next().unwrap_or_default();
            utf8 = charset.is_empty() || charset.eq_ignore_ascii_case("utf-8") || charset.eq_ignore_ascii_case("us-ascii");
            parts.nth(1).unwrap_or(value)
        } else {
            value
        };
        if encoded {
            bytes.extend(percent_decoded(value));
        } else {
            bytes.extend_from_slice(value.as_bytes());
        }
    }
    Some(if utf8 { String::from_utf8_lossy(&bytes).into_owned() } else { latin1(&bytes) })
}

fn percent_decoded(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes.get(at + 1..at + 3).and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    out
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| byte as char).collect()
}

fn in_charset(bytes: &[u8], charset: &str) -> String {
    match charset.to_ascii_lowercase().as_str() {
        "iso-8859-1" | "latin1" | "windows-1252" | "cp1252" | "iso-8859-15" => latin1(bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Words written as `=?utf-8?B?...?=` (RFC 2047).
fn decode_words(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    let mut after_word = false;
    while let Some(start) = rest.find("=?") {
        let word = rest[start + 2..].splitn(3, '?').collect::<Vec<_>>();
        let decoded = match word[..] {
            [charset, kind, tail] => tail.find("?=").and_then(|end| {
                let inside = &tail[..end];
                let bytes = match kind {
                    "B" | "b" => base64::engine::general_purpose::STANDARD.decode(inside.trim_end_matches('=')).ok().or_else(|| {
                        base64::engine::general_purpose::STANDARD_NO_PAD.decode(inside.trim_end_matches('=')).ok()
                    })?,
                    "Q" | "q" => quoted_printable(&inside.replace('_', " "), false),
                    _ => return None,
                };
                let charset = charset.split('*').next().unwrap_or(charset);
                let length = start + 2 + charset.len() + 1 + kind.len() + 1 + end + 2;
                Some((in_charset(&bytes, charset), length))
            }),
            _ => None,
        };
        match decoded {
            Some((decoded, length)) => {
                let between = &rest[..start];
                // Space between two encoded words isn't part of the text.
                if !(after_word && between.trim().is_empty()) {
                    out.push_str(between);
                }
                out.push_str(&decoded);
                rest = &rest[length..];
                after_word = true;
            }
            None => {
                out.push_str(&rest[..start + 2]);
                rest = &rest[start + 2..];
                after_word = false;
            }
        }
    }
    out.push_str(rest);
    out
}

fn quoted_printable(text: &str, lines: bool) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'=' {
            if lines && bytes[at + 1..].starts_with(b"\r\n") {
                at += 3;
                continue;
            }
            if lines && bytes[at + 1..].starts_with(b"\n") {
                at += 2;
                continue;
            }
            let hex = bytes.get(at + 1..at + 3).and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
            if let Some(byte) = hex {
                out.push(byte);
                at += 3;
                continue;
            }
        }
        out.push(bytes[at]);
        at += 1;
    }
    out
}

/// Looks for what is attached in a part of a mail, and in what is in it.
fn entity(raw: &[u8], parts: &mut Vec<Part>, texts: &mut Texts, depth: usize) {
    if depth > DEEPEST {
        return;
    }
    let (headers, body) = split_entity(raw);
    let (kind, details) = with_details(header(&headers, "content-type").unwrap_or("text/plain"));
    let (disposition, about) = with_details(header(&headers, "content-disposition").unwrap_or(""));
    let encoding = header(&headers, "content-transfer-encoding").unwrap_or("").trim().to_ascii_lowercase();
    if kind.starts_with("multipart/") {
        let Some(boundary) = detail(&details, "boundary") else { return };
        // Of the same text in more ways, only one.
        let one_of = kind == "multipart/alternative";
        let mut alternatives = Texts::default();
        for part in split_parts(body, boundary.as_bytes()) {
            entity(part, parts, if one_of { &mut alternatives } else { texts }, depth + 1);
        }
        if one_of {
            Texts::add(&mut texts.plain, &alternatives.text());
        }
        return;
    }
    let name = detail(&about, "filename").or_else(|| detail(&details, "name"));
    let attached = disposition == "attachment";
    let body = match encoding.as_str() {
        "base64" => {
            let clean: Vec<u8> = body.iter().copied().filter(|byte| !byte.is_ascii_whitespace()).collect();
            let clean = clean.strip_suffix(b"==").or_else(|| clean.strip_suffix(b"=")).unwrap_or(&clean);
            base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean).unwrap_or_default()
        }
        "quoted-printable" => quoted_printable(&String::from_utf8_lossy(body), true),
        _ => body.to_vec(),
    };
    // A mail that was sent along: what is in it.
    if kind == "message/rfc822" && !attached {
        let (inner, _) = split_entity(&body);
        let about: Vec<String> = ["from", "date", "subject"]
            .iter()
            .filter_map(|name| Some(format!("{}: {}", name, decode_words(header(&inner, name)?))))
            .collect();
        Texts::add(&mut texts.plain, &format!("--- Sent along ---\n{}", about.join("\n")));
        entity(&body, parts, texts, depth + 1);
        return;
    }
    // The text itself.
    if kind.starts_with("text/") && name.is_none() && !attached {
        let charset = detail(&details, "charset").unwrap_or_default();
        let text = in_charset(&body, &charset);
        match kind.as_str() {
            "text/html" => Texts::add(&mut texts.html, &text),
            _ => Texts::add(&mut texts.plain, &text),
        }
        return;
    }
    if body.is_empty() {
        return;
    }
    let name = file_name(name.as_deref().unwrap_or(""), &kind, parts.len() + 1);
    parts.push(Part { name, bytes: body, inline: !attached && disposition != "attachment" && header(&headers, "content-id").is_some() });
}

/// The parts between the boundaries.
fn split_parts<'a>(body: &'a [u8], boundary: &[u8]) -> Vec<&'a [u8]> {
    let mut marker = b"--".to_vec();
    marker.extend_from_slice(boundary);
    let starts_line = |at: usize| at == 0 || body[at - 1] == b'\n';
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(next) = find(&body[at..], &marker).map(|next| next + at) {
        if starts_line(next) {
            found.push(next);
        }
        at = next + marker.len();
    }
    let mut parts = Vec::new();
    for pair in found.windows(2) {
        let start = pair[0] + marker.len();
        if body[start..].starts_with(b"--") {
            break;
        }
        // From the next line to the line break before the next boundary.
        let Some(line_end) = body[start..pair[1]].iter().position(|&byte| byte == b'\n') else { continue };
        let mut end = pair[1];
        if end > 0 && body[end - 1] == b'\n' {
            end -= 1;
        }
        if end > 0 && body[end - 1] == b'\r' {
            end -= 1;
        }
        let from = start + line_end + 1;
        if from <= end {
            parts.push(&body[from..end]);
        }
    }
    parts
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

// ------------------------------------------------------------- Outlook mails

/// The name Outlook gives what it keeps, by its number and kind.
fn property(number: u16, kind: u16) -> String {
    format!("__substg1.0_{number:04X}{kind:04X}")
}

fn text_of(file: &compound::File, storage: usize, number: u16) -> Option<String> {
    if let Some(stream) = file.child(storage, &property(number, 0x001F)) {
        let words: Vec<u16> = file.read(stream).chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        return Some(String::from_utf16_lossy(&words).trim_end_matches('\0').to_owned());
    }
    let stream = file.child(storage, &property(number, 0x001E))?;
    let bytes = file.read(stream);
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(&bytes);
    Some(match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => latin1(bytes),
    })
}

fn outlook(file: &compound::File, storage: usize, mail: &mut Mail, depth: usize) {
    if depth > DEEPEST {
        return;
    }
    if depth == 0 {
        mail.subject = text_of(file, storage, 0x0037).unwrap_or_default();
        mail.from = text_of(file, storage, 0x0C1A).unwrap_or_default();
    }
    if let Some(text) = text_of(file, storage, 0x1000) {
        Texts::add(&mut mail.text, &text);
    }
    let mut attachments: Vec<(String, usize)> = file
        .children(storage)
        .into_iter()
        .filter_map(|child| Some((file.name(child).strip_prefix("__attach_version1.0_#")?.to_owned(), child)))
        .collect();
    attachments.sort();
    for (_, attachment) in attachments {
        // A mail that was sent along.
        if let Some(inner) = file.child(attachment, &property(0x3701, 0x000D)) {
            outlook(file, inner, mail, depth + 1);
            continue;
        }
        let Some(data) = file.child(attachment, &property(0x3701, 0x0102)) else { continue };
        let bytes = file.read(data);
        if bytes.is_empty() {
            continue;
        }
        let name = [0x3707, 0x3704, 0x3001].iter().find_map(|&number| text_of(file, attachment, number).filter(|name| !name.is_empty()));
        let kind = text_of(file, attachment, 0x370E).unwrap_or_default();
        let inline = text_of(file, attachment, 0x3712).is_some_and(|id| !id.is_empty());
        let name = file_name(name.as_deref().unwrap_or(""), &kind, mail.parts.len() + 1);
        mail.parts.push(Part { name, bytes, inline });
    }
}

/// Reads the files Outlook keeps its mails in, which hold folders and files of their own.
mod compound {
    pub const SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    const END: u32 = 0xFFFF_FFFE;
    const NONE: u32 = 0xFFFF_FFFF;

    struct Entry {
        name: String,
        kind: u8,
        left: u32,
        right: u32,
        child: u32,
        start: u32,
        size: u64,
    }

    pub struct File<'a> {
        bytes: &'a [u8],
        sector: usize,
        fat: Vec<u32>,
        mini_fat: Vec<u32>,
        mini_stream: Vec<u8>,
        cutoff: u64,
        entries: Vec<Entry>,
    }

    fn u16_at(bytes: &[u8], at: usize) -> u16 {
        bytes.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32_at(bytes: &[u8], at: usize) -> u32 {
        bytes.get(at..at + 4).map_or(NONE, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    impl<'a> File<'a> {
        pub fn new(bytes: &'a [u8]) -> Option<Self> {
            if !bytes.starts_with(&SIGNATURE) || bytes.len() < 512 {
                return None;
            }
            let shift = u16_at(bytes, 0x1E);
            if !(7..=16).contains(&shift) {
                return None;
            }
            let sector = 1usize << shift;
            let mut file = File { bytes, sector, fat: Vec::new(), mini_fat: Vec::new(), mini_stream: Vec::new(), cutoff: u32_at(bytes, 0x38) as u64, entries: Vec::new() };
            // Where the table of sectors is.
            let mut places: Vec<u32> = (0..109).map(|at| u32_at(bytes, 0x4C + at * 4)).collect();
            let mut more = u32_at(bytes, 0x44);
            let mut guard = 0;
            while more < END && guard < 1 << 16 {
                let at = file.offset(more)?;
                let count = sector / 4 - 1;
                places.extend((0..count).map(|i| u32_at(bytes, at + i * 4)));
                more = u32_at(bytes, at + count * 4);
                guard += 1;
            }
            let count = u32_at(bytes, 0x2C) as usize;
            for &place in places.iter().filter(|&&place| place < END).take(count) {
                let at = file.offset(place)?;
                file.fat.extend((0..sector / 4).map(|i| u32_at(bytes, at + i * 4)));
            }
            let directory = file.chain_bytes(u32_at(bytes, 0x30), None);
            for raw in directory.chunks_exact(128) {
                let length = (u16_at(raw, 0x40) as usize).min(64);
                let words: Vec<u16> = raw[..length].chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
                let mut size = u64::from(u32_at(raw, 0x78));
                if shift > 9 {
                    size |= u64::from(u32_at(raw, 0x7C)) << 32;
                }
                file.entries.push(Entry {
                    name: String::from_utf16_lossy(&words).trim_end_matches('\0').to_owned(),
                    kind: raw[0x42],
                    left: u32_at(raw, 0x44),
                    right: u32_at(raw, 0x48),
                    child: u32_at(raw, 0x4C),
                    start: u32_at(raw, 0x74),
                    size,
                });
            }
            let root = file.entries.first()?;
            let (start, size) = (root.start, root.size);
            file.mini_stream = file.chain_bytes(start, Some(size));
            let mini_fat = file.chain_bytes(u32_at(bytes, 0x3C), None);
            file.mini_fat = mini_fat.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            Some(file)
        }

        fn offset(&self, sector: u32) -> Option<usize> {
            let at = (sector as usize + 1).checked_mul(self.sector)?;
            (at + self.sector <= self.bytes.len()).then_some(at)
        }

        fn chain_bytes(&self, mut sector: u32, size: Option<u64>) -> Vec<u8> {
            let mut out = Vec::new();
            let mut steps = 0;
            while sector < END && steps <= self.fat.len() {
                let Some(at) = self.offset(sector) else { break };
                out.extend_from_slice(&self.bytes[at..at + self.sector]);
                sector = self.fat.get(sector as usize).copied().unwrap_or(END);
                steps += 1;
            }
            if let Some(size) = size {
                out.truncate(size as usize);
            }
            out
        }

        /// What is in a file inside.
        pub fn read(&self, entry: usize) -> Vec<u8> {
            let Some(entry) = self.entries.get(entry) else { return Vec::new() };
            if entry.size >= self.cutoff {
                return self.chain_bytes(entry.start, Some(entry.size));
            }
            const MINI: usize = 64;
            let (mut out, mut sector, mut steps) = (Vec::new(), entry.start, 0);
            while sector < END && steps <= self.mini_fat.len() {
                let at = sector as usize * MINI;
                let Some(piece) = self.mini_stream.get(at..at + MINI) else { break };
                out.extend_from_slice(piece);
                sector = self.mini_fat.get(sector as usize).copied().unwrap_or(END);
                steps += 1;
            }
            out.truncate(entry.size as usize);
            out
        }

        pub fn name(&self, entry: usize) -> &str {
            self.entries.get(entry).map_or("", |entry| &entry.name)
        }

        /// What is in a folder inside.
        pub fn children(&self, storage: usize) -> Vec<usize> {
            let mut found = Vec::new();
            let Some(first) = self.entries.get(storage).map(|entry| entry.child) else { return found };
            let mut todo = vec![first];
            while let Some(at) = todo.pop() {
                if at >= END || found.contains(&(at as usize)) || found.len() > self.entries.len() {
                    continue;
                }
                let Some(entry) = self.entries.get(at as usize) else { continue };
                if entry.kind != 0 {
                    found.push(at as usize);
                }
                todo.extend([entry.left, entry.right]);
            }
            found
        }

        pub fn child(&self, storage: usize, name: &str) -> Option<usize> {
            self.children(storage).into_iter().find(|&child| self.entries[child].name.eq_ignore_ascii_case(name))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_is_read_once_also_from_a_mail_sent_along() {
        let mail = "From: shop@example.com\r\nSubject: Fwd\r\nContent-Type: multipart/mixed; boundary=a\r\n\r\n--a\r\n\
             Content-Type: text/plain; charset=iso-8859-1\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nSe under =F8nsket\r\n--a\r\n\
             Content-Type: message/rfc822\r\n\r\nFrom: kunde@example.com\r\nSubject: Bestilling\r\n\
             Content-Type: multipart/alternative; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nBestiller 40 stk, 28 cm\r\n\
             --b\r\nContent-Type: text/html\r\n\r\n<html><head><style>p{}</style></head><p>Bestiller 40 stk, 28 cm</p></html>\r\n--b--\r\n--a--\r\n";
        let file = std::env::temp_dir().join(format!("bleed-maker-text-{}.eml", std::process::id()));
        std::fs::write(&file, mail).unwrap();
        let read = read(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        assert!(read.text.contains("Se under ønsket"), "{}", read.text);
        assert!(read.text.contains("from: kunde@example.com") && read.text.contains("subject: Bestilling"), "{}", read.text);
        assert_eq!(read.text.matches("Bestiller 40 stk").count(), 1, "{}", read.text);
        assert_eq!(without_tags("<style>x</style><p>Hei&nbsp;der</p><br>Ha det"), "Hei der\n\nHa det");
    }

    #[test]
    fn attachments_come_out_of_a_mail() {
        let png = [137u8, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3];
        let b64 = base64::engine::general_purpose::STANDARD.encode(png);
        let mail = format!(
            "From: =?utf-8?B?S8OlcmU=?= <k@example.com>\r\nSubject: =?iso-8859-1?Q?Logo_til_tr=F8ye?=\r\n\
             Content-Type: multipart/mixed; boundary=\"outer\"\r\n\r\nThis is a mail.\r\n--outer\r\n\
             Content-Type: multipart/related; boundary=inner\r\n\r\n--inner\r\nContent-Type: text/html\r\n\r\n<p>Hei</p>\r\n\
             --inner\r\nContent-Type: image/png\r\nContent-ID: <sig>\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64}\r\n--inner--\r\n\
             --outer\r\nContent-Type: application/pdf; name=\"print.pdf\"\r\nContent-Disposition: attachment;\r\n filename*=utf-8''tr%C3%B8ye.pdf\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{}\r\n--outer\r\nContent-Type: image/png; name=\"logo.png\"\r\n\
             Content-Disposition: attachment; filename=\"logo.png\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64}\r\n--outer--\r\n",
            base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.4 hello")
        );
        let file = std::env::temp_dir().join(format!("bleed maker mail test {}.eml", std::process::id()));
        std::fs::write(&file, mail).unwrap();
        let read = read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read.subject, "Logo til trøye");
        assert!(read.from.starts_with("Kåre"));
        let names: Vec<_> = read.parts.iter().map(|part| (part.name.as_str(), part.inline)).collect();
        assert_eq!(names, [("Picture 1.png", true), ("trøye.pdf", false), ("logo.png", false)]);
        assert_eq!(read.parts[0].bytes, png);
        assert_eq!(read.parts[1].bytes, b"%PDF-1.4 hello");
    }

    #[test]
    fn same_names_get_numbers() {
        let part = |name: &str| Part { name: name.into(), bytes: vec![1], inline: false };
        let mut parts = vec![part("logo.png"), part("Logo.png"), part("logo.png")];
        name_without_clashes(&mut parts);
        let names: Vec<_> = parts.iter().map(|part| part.name.as_str()).collect();
        assert_eq!(names, ["logo.png", "Logo 2.png", "logo 3.png"]);
    }

    /// Makes an Outlook file the way Windows does, and reads it back.
    #[test]
    fn attachments_come_out_of_an_outlook_mail() {
        use windows::Win32::System::Com::{IStream, StructuredStorage::*, STGM_CREATE, STGM_READWRITE, STGM_SHARE_EXCLUSIVE};
        use windows::core::HSTRING;
        let file = std::env::temp_dir().join(format!("bleed maker outlook test {}.msg", std::process::id()));
        let utf16 = |text: &str| text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let big: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        // SAFETY: plain calls, with what they need.
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            let mode = STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
            let root = StgCreateDocfile(&HSTRING::from(file.as_os_str()), mode, None).unwrap();
            let write = |storage: &IStorage, name: &str, bytes: &[u8]| {
                let stream: IStream = storage.CreateStream(&HSTRING::from(name), mode, 0, 0).unwrap();
                stream.Write(bytes.as_ptr().cast(), bytes.len() as u32, None).ok().unwrap();
            };
            write(&root, &property(0x0037, 0x001F), &utf16("Logos"));
            for (at, (name, bytes)) in [("logo.png", vec![1u8, 2, 3]), ("big.pdf", big.clone())].iter().enumerate() {
                let attachment = root.CreateStorage(&HSTRING::from(format!("__attach_version1.0_#{at:08X}")), mode, 0, 0).unwrap();
                write(&attachment, &property(0x3707, 0x001F), &utf16(name));
                write(&attachment, &property(0x3701, 0x0102), bytes);
            }
            root.Commit(0).unwrap();
        }
        let read = read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read.subject, "Logos");
        assert_eq!(read.parts.len(), 2);
        assert_eq!((read.parts[0].name.as_str(), &read.parts[0].bytes[..]), ("logo.png", &[1u8, 2, 3][..]));
        assert_eq!((read.parts[1].name.as_str(), &read.parts[1].bytes), ("big.pdf", &big));
    }
}
