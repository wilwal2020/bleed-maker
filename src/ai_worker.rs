//! Sends pictures to Google away from the window, one at a time, and makes new files of what
//! comes back. The original is never changed.

use std::{
    fmt::Write as _,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use image::{DynamicImage, ImageFormat, RgbaImage, imageops::FilterType};
use serde_json::Value;

use crate::{
    ai_http::{self, Failure, Stop},
    ai_key,
    gemini::{self, Ask, Task},
    image_file,
    preview::{Photo, screen},
    sheet::DPI,
    trace::Segment,
    vector::{Choices, Drawing, open_image},
    worker::{load, unless_it_breaks},
};

/// The longest side that is sent to be changed. Larger pictures are made smaller first.
const LONGEST_SENT: u32 = 3072;
/// How long to wait before trying again, and how often.
const WAITS: [u64; 2] = [2, 8];
/// Changed this much, the result is shown with a warning.
pub const CHANGED_A_LOT: f32 = 4.0;

pub enum Command {
    Open(PathBuf),
    Run { file: PathBuf, ask: Ask, round: u64 },
    /// Finds out what a dollar is in kroner.
    Rate,
    /// Asks Google whether this key works. Costs nothing.
    TestKey(String),
    /// Turns or flips a picture, into the file `to`.
    Turn { file: PathBuf, how: Turn, to: PathBuf },
}

/// How a picture is turned before it is sent, when it was taken sideways.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Turn {
    Left,
    Right,
    /// As in a mirror.
    Flip,
}

/// A picture as it is on screen, and its size.
pub struct Opened {
    pub photo: Arc<Photo>,
    pub size: (u32, u32),
}

pub enum Event {
    Opened(PathBuf, Opened),
    Unreadable(PathBuf, String),
    Sending(PathBuf),
    /// Why, and how many seconds until the next try.
    Waiting(PathBuf, String, u64),
    Done(PathBuf, Made),
    /// Why, and what it cost anyway, in dollars.
    Failed(PathBuf, String, f64),
    Stopped(PathBuf),
    /// Kroner for a dollar.
    Rate(f64),
    KeyTested(Result<(), String>),
    /// A picture that was turned, and the file it is in now.
    Turned(PathBuf, Result<PathBuf, String>),
}

/// A new file.
pub struct Made {
    pub file: PathBuf,
    pub opened: Opened,
    /// US dollars.
    pub cost: f64,
    /// How much of the picture changed a lot, in percent.
    pub changed: f32,
}

/// Where requests go, and the key to send, if it isn't the one in Credential Manager.
#[derive(Clone)]
pub struct Setup {
    pub server: String,
    pub key: Option<String>,
}

impl Default for Setup {
    fn default() -> Self {
        Self { server: gemini::GOOGLE.into(), key: None }
    }
}

pub fn start(setup: Setup, stop: Arc<Stop>, wake: impl Fn() + Send + 'static) -> (Sender<Command>, Receiver<Event>) {
    let (commands, todo) = channel();
    let (news, events) = channel();
    thread::spawn(move || {
        let tell = |event| {
            let _ = news.send(event);
            wake();
        };
        for command in todo {
            match command {
                Command::Open(file) => match unless_it_breaks(|| open(&file)) {
                    Ok(opened) => tell(Event::Opened(file, opened)),
                    Err(why) => tell(Event::Unreadable(file, why)),
                },
                Command::Run { file, ask, round } => {
                    if stop.round() != round {
                        tell(Event::Stopped(file));
                        continue;
                    }
                    tell(Event::Sending(file.clone()));
                    let said = |why, wait| tell(Event::Waiting(file.clone(), why, wait));
                    match run(&setup, &stop, round, &file, &ask, said) {
                        Ok(made) => tell(Event::Done(file, made)),
                        Err(Ended::Stopped) => tell(Event::Stopped(file)),
                        Err(Ended::Failed(why, cost)) => tell(Event::Failed(file, why, cost)),
                    }
                }
                Command::Rate => {
                    let asked = ai_http::request("GET", gemini::NORGES_BANK, "", &[], 30, &stop, stop.round());
                    if let Ok((200, text)) = asked
                        && let Some((rate, _)) = gemini::rate(&String::from_utf8_lossy(&text))
                    {
                        tell(Event::Rate(rate));
                    }
                }
                Command::TestKey(key) => tell(Event::KeyTested(test_key(&setup, &key, &stop))),
                Command::Turn { file, how, to } => {
                    let turned = unless_it_breaks(|| turn(&file, how, &to));
                    tell(Event::Turned(file, turned));
                }
            }
        }
    });
    (commands, events)
}

/// The picture as it looks, with what was deleted here taken away, but not the background
/// that was removed: the AI does that better from the original.
pub fn pixels(file: &Path) -> Result<RgbaImage, String> {
    Ok(pixels_and_dpi(file)?.0)
}

/// The same, with how many of them make an inch on paper.
fn pixels_and_dpi(file: &Path) -> Result<(RgbaImage, f64), String> {
    if image_file::is_pdf(file) {
        let sheet = load(file, false)?;
        let pixels = (0..sheet.width * sheet.height).flat_map(|at| sheet.visible(at)).collect();
        let picture = RgbaImage::from_raw(sheet.width as u32, sheet.height as u32, pixels).ok_or("Can't open this PDF")?;
        Ok((picture, crate::sheet::DPI))
    } else {
        let opened = image_file::open_with_background(file)?;
        let dpi = opened.dpi;
        Ok((opened.to_screen(), dpi))
    }
}

/// Turns or flips a picture into a new file, which keeps its size on paper. What was deleted
/// from it stays deleted, but its background stays, as for sending.
fn turn(file: &Path, how: Turn, to: &Path) -> Result<PathBuf, String> {
    let (picture, dpi) = pixels_and_dpi(file)?;
    let picture = match how {
        Turn::Left => image::imageops::rotate270(&picture),
        Turn::Right => image::imageops::rotate90(&picture),
        Turn::Flip => image::imageops::flip_horizontal(&picture),
    };
    write(to, &with_dpi(png(&picture)?, dpi))
}

/// A PNG that says how many pixels make an inch, so that it is printed at that size.
pub fn with_dpi(png: Vec<u8>, dpi: f64) -> Vec<u8> {
    // Right after the header, which is always the first part.
    const AFTER_HEADER: usize = 8 + 25;
    if png.len() < AFTER_HEADER || !png.starts_with(b"\x89PNG") || !dpi.is_finite() || dpi <= 0.0 {
        return png;
    }
    let per_metre = (dpi / 0.0254).round() as u32;
    let mut part = b"pHYs".to_vec();
    part.extend(per_metre.to_be_bytes());
    part.extend(per_metre.to_be_bytes());
    part.push(1);
    let mut chunk = 9_u32.to_be_bytes().to_vec();
    chunk.extend(&part);
    chunk.extend(crc32(&part).to_be_bytes());
    [&png[..AFTER_HEADER], &chunk, &png[AFTER_HEADER..]].concat()
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn opened(picture: &RgbaImage) -> Opened {
    let pixels = picture.as_raw().as_chunks::<4>().0;
    Opened { photo: Arc::new(Photo::new(picture.width() as usize, pixels)), size: picture.dimensions() }
}

fn open(file: &Path) -> Result<Opened, String> {
    if is_svg(file) {
        // Drawn again from the picture it was traced from, which is kept beside it.
        let picture = file.with_extension("png");
        if !picture.exists() {
            return Err("The PNG this vector was made from is gone".into());
        }
        return Ok(opened(&vector_of(&picture)?.1));
    }
    Ok(opened(&pixels(file)?))
}

pub fn is_svg(file: &Path) -> bool {
    file.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

/// Traces a picture into shapes, as Image to vector does with what it starts with: the SVG,
/// and how it looks.
fn vector_of(picture: &Path) -> Result<(String, RgbaImage), String> {
    let source = open_image(picture)?;
    let drawing = source.draw(&Choices::new(&source, 0.0));
    if drawing.mask.is_empty() {
        return Err("Everything in this picture is see-through".into());
    }
    let sheet = drawing.to_sheet();
    // Without the opacity multiplied in, as pictures are kept.
    let pixels = (0..sheet.width * sheet.height).flat_map(|at| {
        let [r, g, b, a] = sheet.visible(at);
        let plain = |v: u8| if a == 0 { 0 } else { (u16::from(v) * 255 / u16::from(a)).min(255) as u8 };
        [plain(r), plain(g), plain(b), a]
    });
    let look = RgbaImage::from_raw(sheet.width as u32, sheet.height as u32, pixels.collect()).ok_or("Can't draw the vector")?;
    Ok((svg_of(&drawing), look))
}

/// The shapes as an SVG file, one path for each colour, from the bottom up, at their size on paper.
pub fn svg_of(drawing: &Drawing) -> String {
    let mm = |px: usize| px as f64 / DPI * 25.4;
    let (w, h) = (drawing.width, drawing.height);
    let mut svg = String::new();
    let _ = write!(
        svg,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" \
         width=\"{:.2}mm\" height=\"{:.2}mm\" viewBox=\"0 0 {w} {h}\">\n",
        mm(w),
        mm(h)
    );
    for layer in &drawing.layers {
        let [r, g, b] = screen(layer.ink).map(|v| v.round().clamp(0.0, 255.0) as u8);
        let _ = write!(svg, "<path fill=\"#{r:02x}{g:02x}{b:02x}\" fill-rule=\"evenodd\" d=\"");
        for shape in &layer.shapes {
            let [x, y] = shape.start;
            let _ = write!(svg, "M{x:.2} {y:.2}");
            for segment in &shape.segments {
                let _ = match *segment {
                    Segment::Line([x, y]) => write!(svg, "L{x:.2} {y:.2}"),
                    Segment::Curve([ax, ay], [bx, by], [x, y]) => {
                        write!(svg, "C{ax:.2} {ay:.2} {bx:.2} {by:.2} {x:.2} {y:.2}")
                    }
                };
            }
            svg.push('Z');
        }
        svg.push_str("\"/>\n");
    }
    svg.push_str("</svg>\n");
    svg
}

enum Ended {
    Stopped,
    Failed(String, f64),
}

fn test_key(setup: &Setup, key: &str, stop: &Stop) -> Result<(), String> {
    let url = format!("{}/v1beta/models/{}", setup.server, gemini::MODEL);
    let headers = format!("x-goog-api-key: {key}\r\n");
    match ai_http::request("GET", &url, &headers, &[], 30, stop, stop.round()) {
        Ok((200, _)) => Ok(()),
        Ok((status, body)) => Err(gemini::problem(status, &body).0),
        Err(Failure::Stopped) => Err("Stopped".into()),
        Err(Failure::NoAnswer(why)) => Err(format!("Couldn't reach Google: {why}")),
    }
}

/// The colour most of the edge of a picture has, to pad it out with and to see it on.
pub fn edge_colour(picture: &RgbaImage) -> [u8; 4] {
    let (w, h) = picture.dimensions();
    let edge = (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain((0..h).flat_map(|y| [(0, y), (w - 1, y)]));
    // Colours that are close count as one.
    let mut groups: std::collections::HashMap<[u8; 4], ([u64; 4], u64)> = std::collections::HashMap::new();
    for (x, y) in edge {
        let pixel = picture.get_pixel(x, y).0;
        let group = groups.entry(pixel.map(|v| v >> 4)).or_default();
        (0..4).for_each(|i| group.0[i] += u64::from(pixel[i]));
        group.1 += 1;
    }
    let most = groups.into_values().max_by_key(|(_, count)| *count);
    most.map_or([255; 4], |(sum, count)| sum.map(|v| (v / count.max(1)) as u8))
}

pub fn png(picture: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut bytes = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(picture.clone()).write_to(&mut bytes, ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(bytes.into_inner())
}

fn run(setup: &Setup, stop: &Stop, round: u64, file: &Path, ask: &Ask, said: impl Fn(String, u64)) -> Result<Made, Ended> {
    let failed = |why: String| Ended::Failed(why, 0.0);
    let key = match &setup.key {
        Some(key) => key.clone(),
        None => ai_key::saved().ok_or_else(|| failed("Add your API key first".into()))?,
    };
    if ask.task == Task::Own && ask.extra.trim().is_empty() {
        return Err(failed("Write what the AI should do first".into()));
    }
    let (original, dpi) = unless_it_breaks(|| pixels_and_dpi(file)).map_err(failed)?;
    let (w, h) = original.dimensions();
    let longest = w.max(h);
    if ask.keep_size && ask.task == Task::Upscale {
        return Err(failed("Upscale makes it larger. Choose 2K, 4K or 8K for it".into()));
    }
    // As large as the original: the next size up, made smaller at the end.
    let size = match ask.keep_size {
        true => gemini::Size::ALL.into_iter().find(|size| size.pixels() >= longest).unwrap_or(gemini::Size::Eight),
        false => ask.size,
    };
    let ask = &Ask { size, ..ask.clone() };
    if ask.task == Task::Upscale && longest >= ask.size.pixels() {
        let size = ask.size.name();
        return Err(failed(format!("This image is already {w} × {h}, as large as {size}. Choose a larger size to upscale it")));
    }
    let ask = Ask { see_through: original.pixels().any(|pixel| pixel.0[3] < 250), ..ask.clone() };
    // Made smaller if it is very large, then padded out to a shape the model can make.
    let sent = if longest > LONGEST_SENT {
        let scale = f64::from(LONGEST_SENT) / f64::from(longest);
        let size = [w, h].map(|v| ((f64::from(v) * scale).round() as u32).max(1));
        image::imageops::resize(&original, size[0], size[1], FilterType::Lanczos3)
    } else {
        original.clone()
    };
    let (sw, sh) = sent.dimensions();
    let shape = gemini::ratio(sw, sh);
    let (pw, ph, left, top) = gemini::padded(sw, sh, shape);
    let mut canvas = RgbaImage::from_pixel(pw, ph, image::Rgba(if ask.see_through { [0; 4] } else { edge_colour(&sent) }));
    image::imageops::overlay(&mut canvas, &sent, i64::from(left), i64::from(top));
    let reference = match &ask.reference {
        Some(path) => Some(unless_it_breaks(|| reference_png(path)).map_err(|why| failed(format!("The reference picture can't be used ({why})")))?),
        None => None,
    };
    let body = gemini::body(&ask, &png(&canvas).map_err(failed)?, shape, reference.as_deref());
    drop(canvas);

    let url = format!("{}/v1beta/interactions", setup.server);
    let headers = format!("x-goog-api-key: {key}\r\ncontent-type: application/json\r\n");
    // Larger pictures take longer.
    let wait = if ask.size.pixels() >= 4096 { 600 } else { 360 };
    let mut tries = 0;
    let answer = loop {
        let why = match ai_http::request("POST", &url, &headers, body.as_bytes(), wait, stop, round) {
            Ok((200, text)) => break text,
            Ok((status, text)) => {
                let (why, again) = gemini::problem(status, &text);
                if !again {
                    return Err(failed(why));
                }
                why
            }
            Err(Failure::Stopped) => return Err(Ended::Stopped),
            Err(Failure::NoAnswer(why)) => format!("No answer from Google ({why}). Trying again"),
        };
        let Some(&seconds) = WAITS.get(tries) else {
            return Err(failed(why.replace(". Trying again", "")));
        };
        tries += 1;
        said(why, seconds);
        // Waits in small steps, so that it can be stopped.
        let until = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < until {
            if stop.round() != round {
                return Err(Ended::Stopped);
            }
            thread::sleep(Duration::from_millis(100));
        }
    };
    drop(body);
    let answer: Value = serde_json::from_slice(&answer).map_err(|e| failed(format!("Google's answer can't be read ({e})")))?;
    let cost = gemini::cost(&answer, ask.size);
    let paid = |why: String| Ended::Failed(why, cost);
    let picture = gemini::picture(&answer).map_err(paid)?;
    drop(answer);
    let got = image::load_from_memory(&picture).map_err(|e| paid(format!("Google's picture can't be opened ({e})")))?.into_rgba8();
    drop(picture);
    // The padding is cut off again.
    let (x, y, width, height) = gemini::unpadded(got.dimensions(), (pw, ph), (sw, sh), (left, top));
    let result = image::imageops::crop_imm(&got, x, y, width, height).to_image();
    drop(got);
    let result = match ask.keep_size && result.dimensions() != (w, h) {
        true => image::imageops::resize(&result, w, h, FilterType::Lanczos3),
        false => result,
    };
    let changed = changed(&original, &result);
    let target = new_name(file, ask.task);
    // As large on paper as the original, with more pixels in the same space.
    let dpi = dpi * f64::from(result.width()) / f64::from(w.max(1));
    let bytes = with_dpi(png(&result).map_err(paid)?, dpi);
    let target = write(&target, &bytes).map_err(paid)?;
    // Made for vector: traced at once, and the vector is what comes back. If that can't be
    // done, the picture still can be.
    if ask.task == Task::Flat
        && let Ok((svg, look)) = unless_it_breaks(|| vector_of(&target))
        && let Ok(file) = write(&target.with_extension("svg"), svg.as_bytes())
    {
        return Ok(Made { file, opened: opened(&look), cost, changed });
    }
    Ok(Made { file: target, opened: opened(&result), cost, changed })
}

/// A reference picture, made small, as it only shows what is wanted.
fn reference_png(file: &Path) -> Result<Vec<u8>, String> {
    let picture = pixels(file)?;
    let (w, h) = picture.dimensions();
    let longest = w.max(h);
    let picture = match longest > 1024 {
        true => {
            let scale = 1024.0 / f64::from(longest);
            image::imageops::resize(&picture, ((f64::from(w) * scale) as u32).max(1), ((f64::from(h) * scale) as u32).max(1), FilterType::Triangle)
        }
        false => picture,
    };
    png(&picture)
}

/// How much of the result is very different from the original, in percent, both seen on the
/// colour of the original's edge. Worked out on small copies, so it is quick.
pub fn changed(original: &RgbaImage, result: &RgbaImage) -> f32 {
    let (w, h) = original.dimensions();
    let scale = (400.0 / f64::from(w.max(h))).min(1.0);
    let size = [w, h].map(|v| ((f64::from(v) * scale).round() as u32).max(1));
    let small = |picture: &RgbaImage| image::imageops::resize(picture, size[0], size[1], FilterType::Triangle);
    let (a, b) = (small(original), small(result));
    let behind = edge_colour(original).map(f32::from);
    let seen = |pixel: [u8; 4]| {
        let part = f32::from(pixel[3]) / 255.0;
        [0, 1, 2].map(|i| f32::from(pixel[i]) * part + behind[i] * (1.0 - part))
    };
    let far = a.pixels().zip(b.pixels()).filter(|(a, b)| {
        let (a, b) = (seen(a.0), seen(b.0));
        (0..3).any(|i| (a[i] - b[i]).abs() > 48.0)
    });
    far.count() as f32 / (size[0] * size[1]) as f32 * 100.0
}

/// Beside the original, with what was done in its name, and a number if that is taken.
pub fn new_name(file: &Path, task: Task) -> PathBuf {
    use crate::settings::Made;
    let made = match task {
        Task::Background => Made::AiBackground,
        Task::CleanCutout => Made::AiCleanCutout,
        Task::Upscale => Made::AiUpscale,
        Task::Clean => Made::AiClean,
        Task::Flat => Made::AiFlat,
        Task::Own => Made::AiOwn,
    };
    let named = |n: u32| crate::settings::made_name(file, made, n, "png");
    // Also free for the vector made beside it.
    let free = |path: &PathBuf| !path.exists() && !path.with_extension("svg").exists();
    (1..1000).map(named).find(free).unwrap_or_else(|| named(1000))
}

/// Writes the file, or where files can always be written if its folder can't be.
pub fn write(target: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    if std::fs::write(target, bytes).is_ok() {
        return Ok(target.to_owned());
    }
    let folder = std::env::temp_dir().join("Bleed Maker AI");
    std::fs::create_dir_all(&folder).map_err(|e| format!("Can't save the new file ({e})"))?;
    let elsewhere = folder.join(target.file_name().unwrap_or_default());
    std::fs::write(&elsewhere, bytes).map_err(|e| format!("Can't save the new file ({e})"))?;
    Ok(elsewhere)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{TcpListener, TcpStream},
        sync::Mutex,
    };

    #[test]
    fn a_larger_result_is_as_large_on_paper() {
        let picture = RgbaImage::from_pixel(40, 20, image::Rgba([10, 20, 30, 255]));
        let bytes = with_dpi(png(&picture).unwrap(), 600.0);
        // Still a picture that opens, and the dpi is found again.
        assert_eq!(image::load_from_memory(&bytes).unwrap().into_rgba8(), picture);
        let file = std::env::temp_dir().join(format!("bleed-maker dpi {}.png", std::process::id()));
        std::fs::write(&file, &bytes).unwrap();
        let opened = image_file::open(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!((opened.dpi - 600.0).abs() < 0.1, "{}", opened.dpi);
    }

    /// What the pretend server answers, one after the other: status and body. The last one
    /// is given again when they run out. It keeps what it was sent.
    pub struct Pretend {
        pub server: String,
        pub asked: Arc<Mutex<Vec<(String, String)>>>,
    }

    /// A pretend Google on this PC, so that nothing is paid for. A delay holds each answer
    /// back.
    pub fn pretend(answers: Vec<(u16, String)>, delay: Duration) -> Pretend {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let kept = asked.clone();
        thread::spawn(move || {
            let mut answers = answers.into_iter().peekable();
            let mut last = (500, String::new());
            for stream in listener.incoming().flatten() {
                let next = answers.next().unwrap_or_else(|| last.clone());
                last = next.clone();
                let kept = kept.clone();
                thread::spawn(move || answer(stream, next, delay, &kept));
            }
        });
        Pretend { server, asked }
    }

    fn answer(mut stream: TcpStream, (status, body): (u16, String), delay: Duration, asked: &Mutex<Vec<(String, String)>>) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let (mut first, mut length, mut headers) = (String::new(), 0, String::new());
        reader.read_line(&mut first).unwrap();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap_or(0);
            }
            headers.push_str(&line);
        }
        let mut sent = vec![0; length];
        reader.read_exact(&mut sent).unwrap();
        asked.lock().unwrap().push((format!("{first}{headers}"), String::from_utf8_lossy(&sent).into_owned()));
        thread::sleep(delay);
        let reply = format!("HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        let _ = stream.write_all(reply.as_bytes());
    }

    /// An answer with this picture in it, as Google gives it.
    pub fn answer_with(picture: &RgbaImage) -> String {
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(png(picture).unwrap());
        serde_json::json!({
            "status": "completed",
            "usage": {"total_input_tokens": 1185, "total_output_tokens": 1680, "total_thought_tokens": 1215,
                "output_tokens_by_modality": [{"modality": "image", "tokens": 1680}]},
            "steps": [{"type": "model_output", "content": [{"type": "image", "data": data}]}]
        })
        .to_string()
    }

    /// A made-up logo: a red disc on white.
    pub fn made_up_logo(file: &Path, size: (u32, u32)) {
        let (w, h) = size;
        let picture = RgbaImage::from_fn(w, h, |x, y| {
            let far = (x as f32 - w as f32 / 2.0).hypot(y as f32 - h as f32 / 2.0);
            image::Rgba(if far < h as f32 / 3.0 { [210, 30, 40, 255] } else { [255; 4] })
        });
        picture.save(file).unwrap();
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("bleed-maker-ai-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn until_done(events: &Receiver<Event>) -> Vec<Event> {
        let mut seen = Vec::new();
        loop {
            let event = events.recv_timeout(Duration::from_secs(30)).expect("an answer in time");
            let last = matches!(event, Event::Done(..) | Event::Failed(..) | Event::Stopped(_));
            seen.push(event);
            if last {
                return seen;
            }
        }
    }

    const KEY: &str = "made-up-key-for-tests-0000000000";

    #[test]
    fn what_was_taken_out_with_the_tools_is_not_sent() {
        let folder = folder("edited");
        let file = folder.join("logo.png");
        made_up_logo(&file, (300, 200));
        // The left half deleted with a selection, as the tool bar does it.
        let left = vec![[0.0, 0.0], [0.5, 0.0], [0.5, 1.0], [0.0, 1.0]];
        // And the background removed with a click, which the AI gets back.
        let cut = crate::edit::Cut { points: vec![[0.99, 0.99]], everywhere: true, ..Default::default() };
        let edits = crate::edit::Edits { erased: vec![crate::edit::Erase { outline: left, outside: false }], cut, ..Default::default() };
        assert!(crate::edit::set(&file, edits));
        let before = std::fs::read(&file).unwrap();
        let back = RgbaImage::from_pixel(300, 200, image::Rgba([10, 200, 30, 255]));
        let google = pretend(vec![(200, answer_with(&back))], Duration::ZERO);
        let setup = Setup { server: google.server.clone(), key: Some(KEY.into()) };
        let stop = Arc::new(Stop::default());
        let (commands, events) = start(setup, stop.clone(), || {});
        let ask = Ask { task: gemini::Task::Clean, size: gemini::Size::One, text: String::new(), see_through: false, extra: String::new(), keep_size: false, reference: None };
        commands.send(Command::Run { file: file.clone(), ask, round: stop.round() }).unwrap();
        assert!(matches!(until_done(&events).pop(), Some(Event::Done(..))));
        let asked = google.asked.lock().unwrap();
        let body: Value = serde_json::from_str(&asked[0].1).unwrap();
        use base64::Engine as _;
        let png = base64::engine::general_purpose::STANDARD.decode(body["input"][0]["data"].as_str().unwrap()).unwrap();
        let sent = image::load_from_memory(&png).unwrap().into_rgba8();
        // Nothing of the left half went, the right half did, and the file itself is as it was.
        let (w, h) = sent.dimensions();
        assert_eq!(sent.get_pixel(w / 2 - 30, h / 2).0[3], 0);
        assert!(sent.get_pixel(w / 2 + 30, h / 2).0[3] > 200);
        assert!(sent.get_pixel(w - 3, h - 3).0[3] > 200, "the background is sent along");
        assert_eq!(body["response_format"]["background"], "transparent");
        assert_eq!(std::fs::read(&file).unwrap(), before);
        drop(asked);
        crate::edit::set(&file, crate::edit::Edits::default());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_result_for_vector_is_traced_into_an_svg() {
        let folder = folder("vector");
        let file = folder.join("logo.png");
        made_up_logo(&file, (300, 200));
        // A red square on nothing, as Google sends it back.
        let back = RgbaImage::from_fn(600, 400, |x, y| {
            image::Rgba(if (200..400).contains(&x) && (100..300).contains(&y) { [220, 20, 30, 255] } else { [0; 4] })
        });
        let google = pretend(vec![(200, answer_with(&back))], Duration::ZERO);
        let setup = Setup { server: google.server.clone(), key: Some(KEY.into()) };
        let stop = Arc::new(Stop::default());
        let (commands, events) = start(setup, stop.clone(), || {});
        let ask = Ask { task: gemini::Task::Flat, size: gemini::Size::Two, text: String::new(), see_through: false, extra: String::new(), keep_size: false, reference: None };
        commands.send(Command::Run { file: file.clone(), ask, round: stop.round() }).unwrap();
        let Some(Event::Done(_, made)) = until_done(&events).pop() else { panic!("it failed") };
        // The vector is the result, with the picture it was traced from beside it.
        assert_eq!(made.file, folder.join("logo (AI for vector).svg"));
        assert!(folder.join("logo (AI for vector).png").exists());
        let svg = std::fs::read_to_string(&made.file).unwrap();
        assert!(svg.starts_with("<?xml") && svg.trim_end().ends_with("</svg>"));
        assert_eq!(svg.matches("<path ").count(), 1, "one colour, one path");
        assert!(svg.contains("fill-rule=\"evenodd\"") && svg.contains(" d=\"M"));
        // Shown as it looks: red in the middle, nothing at the corner.
        let shown = open(&made.file).unwrap();
        assert_eq!(shown.size, made.opened.size);
        let photo = image::RgbaImage::from_raw(shown.size.0, shown.size.1, made_pixels(&made.file)).unwrap();
        let middle = photo.get_pixel(shown.size.0 / 2, shown.size.1 / 2).0;
        assert!(middle[0] > 150 && middle[1] < 100 && middle[3] == 255, "{middle:?}");
        assert_eq!(photo.get_pixel(2, 2).0[3], 0);
        // A next one gets a number, as the SVG has the name.
        std::fs::remove_file(folder.join("logo (AI for vector).png")).unwrap();
        assert_eq!(new_name(&file, gemini::Task::Flat), folder.join("logo (AI for vector) 2.png"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// How a vector made here looks, as pixels.
    fn made_pixels(svg: &Path) -> Vec<u8> {
        vector_of(&svg.with_extension("png")).unwrap().1.into_raw()
    }

    #[test]
    fn a_result_becomes_a_new_file_and_the_original_stays() {
        let folder = folder("new-file");
        let file = folder.join("logo.png");
        made_up_logo(&file, (300, 200));
        let before = std::fs::read(&file).unwrap();
        // Google sends a picture of the padded shape back, twice as large.
        let back = RgbaImage::from_fn(600, 400, |x, _| image::Rgba(if x < 300 { [200, 30, 40, 255] } else { [250; 4] }));
        // Busy at first: it tries again.
        let google = pretend(vec![(503, "{}".into()), (200, answer_with(&back))], Duration::ZERO);
        let setup = Setup { server: google.server.clone(), key: Some(KEY.into()) };
        let stop = Arc::new(Stop::default());
        let (commands, events) = start(setup, stop.clone(), || {});
        let ask = Ask { task: gemini::Task::Clean, size: gemini::Size::Two, text: String::new(), see_through: false, extra: String::new(), keep_size: false, reference: None };
        commands.send(Command::Run { file: file.clone(), ask, round: stop.round() }).unwrap();
        let seen = until_done(&events);
        assert!(seen.iter().any(|e| matches!(e, Event::Waiting(_, why, 2) if why.contains("503"))));
        let Some(Event::Done(_, made)) = seen.last() else { panic!("it failed") };
        assert_eq!(made.file, folder.join("logo (AI clean-up).png"));
        // 300 x 200 is padded to 3:2, which it already is.
        assert_eq!(made.opened.size, (600, 400));
        assert!((made.cost - 0.0613).abs() < 0.0001);
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert!(made.file.exists());

        // What was sent: the key only in its header, the picture, and store:false.
        let asked = google.asked.lock().unwrap();
        assert_eq!(asked.len(), 2);
        let (head, body) = &asked[1];
        assert!(head.starts_with("POST /v1beta/interactions"));
        assert!(head.contains(&format!("x-goog-api-key: {KEY}")));
        assert!(!body.contains(KEY));
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!((body["store"].clone(), body["response_format"]["aspect_ratio"].clone()), (false.into(), "3:2".into()));
        drop(asked);

        // A second one gets a number.
        assert_eq!(new_name(&file, gemini::Task::Clean), folder.join("logo (AI clean-up) 2.png"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn refusals_and_bad_keys_are_not_tried_again() {
        let folder = folder("refused");
        let file = folder.join("logo.png");
        made_up_logo(&file, (200, 200));
        let bad_key = r#"{"error": {"code": 400, "message": "API key not valid. Please pass a valid API key."}}"#;
        let refused = r#"{"steps": [{"type": "model_output", "content": [{"type": "text", "text": "I can't edit this image."}]}],
                          "usage": {"total_input_tokens": 1185, "total_output_tokens": 0}}"#;
        let google = pretend(vec![(400, bad_key.into()), (200, refused.into())], Duration::ZERO);
        let setup = Setup { server: google.server.clone(), key: Some(KEY.into()) };
        let stop = Arc::new(Stop::default());
        let (commands, events) = start(setup, stop.clone(), || {});
        let ask = Ask { task: gemini::Task::Background, size: gemini::Size::One, text: String::new(), see_through: false, extra: String::new(), keep_size: false, reference: None };
        for _ in 0..2 {
            commands.send(Command::Run { file: file.clone(), ask: ask.clone(), round: stop.round() }).unwrap();
        }
        let Some(Event::Failed(_, why, 0.0)) = until_done(&events).pop() else { panic!("it didn't fail") };
        assert_eq!(why, "Google didn't accept the API key");
        let Some(Event::Failed(_, why, cost)) = until_done(&events).pop() else { panic!("it didn't fail") };
        assert!(why.contains("I can't edit this image") && cost > 0.0);
        assert_eq!(google.asked.lock().unwrap().len(), 2);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_request_on_its_way_can_be_stopped() {
        let folder = folder("stopped");
        let file = folder.join("logo.png");
        made_up_logo(&file, (200, 200));
        let back = RgbaImage::from_pixel(200, 200, image::Rgba([1, 2, 3, 255]));
        let google = pretend(vec![(200, answer_with(&back))], Duration::from_secs(20));
        let setup = Setup { server: google.server.clone(), key: Some(KEY.into()) };
        let stop = Arc::new(Stop::default());
        let (commands, events) = start(setup, stop.clone(), || {});
        let ask = Ask { task: gemini::Task::Upscale, size: gemini::Size::Two, text: String::new(), see_through: false, extra: String::new(), keep_size: false, reference: None };
        let round = stop.round();
        commands.send(Command::Run { file: file.clone(), ask: ask.clone(), round }).unwrap();
        commands.send(Command::Run { file: file.clone(), ask, round }).unwrap();
        assert!(matches!(events.recv_timeout(Duration::from_secs(10)).unwrap(), Event::Sending(_)));
        thread::sleep(Duration::from_millis(300));
        let asked = Instant::now();
        stop.stop();
        assert!(matches!(until_done(&events).pop(), Some(Event::Stopped(_))));
        // The one in line is left out too, and nothing waited for the slow answer.
        assert!(matches!(until_done(&events).pop(), Some(Event::Stopped(_))));
        assert!(asked.elapsed() < Duration::from_secs(5));
        assert!(!folder.join("logo (AI upscaled).png").exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_shape_check_sees_what_changed() {
        // More white than red on the edge, so white is what it is seen on.
        let logo = RgbaImage::from_fn(200, 100, |x, _| image::Rgba(if x < 80 { [200, 0, 0, 255] } else { [255; 4] }));
        assert!(changed(&logo, &logo) < 0.5);
        // The same, larger: nothing changed.
        let larger = image::imageops::resize(&logo, 800, 400, FilterType::Nearest);
        assert!(changed(&logo, &larger) < 2.0);
        // With the white made see-through, it looks the same on the white edge.
        let clear = RgbaImage::from_fn(200, 100, |x, _| image::Rgba(if x < 80 { [200, 0, 0, 255] } else { [0; 4] }));
        assert!(changed(&logo, &clear) < 2.0);
        // Its red part, 40 % of it, drawn in another colour.
        let other = RgbaImage::from_fn(200, 100, |x, _| image::Rgba(if x < 80 { [0, 0, 200, 255] } else { [255; 4] }));
        assert!(changed(&logo, &other) > 35.0);
    }
}


