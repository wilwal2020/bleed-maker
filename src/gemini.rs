//! Google's image model Nano Banana 3: what to ask it, and what its answers mean. Requests go
//! to the Interactions API with `store: false`, so Google doesn't keep the artwork.
//! Prices are Google's list prices (ai.google.dev, December 2026), in US dollars.

use base64::Engine as _;
use serde_json::{Value, json};

pub const MODEL: &str = "gemini-nano-banana-3";
pub const GOOGLE: &str = "https://generativelanguage.googleapis.com";

/// What the model is asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Background,
    /// Clean-up and no background, in one go.
    CleanCutout,
    Upscale,
    Clean,
    Flat,
    /// What the user writes.
    Own,
}

impl Task {
    pub const ALL: [Self; 6] = [Self::Background, Self::CleanCutout, Self::Clean, Self::Upscale, Self::Flat, Self::Own];

    pub fn name(self) -> &'static str {
        match self {
            Self::Background => "Remove background",
            Self::CleanCutout => "Clean up, no background",
            Self::Upscale => "Upscale",
            Self::Clean => "Clean up a bad logo",
            Self::Flat => "Ready for vector",
            Self::Own => "Own instructions",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::Background => "A see-through PNG. Keeps glows and soft edges",
            Self::CleanCutout => "A bad logo made sharp, on a see-through background",
            Self::Upscale => "Redrawn larger, with sharp new detail",
            Self::Clean => "Sharper edges, flat colours, no JPEG noise",
            Self::Flat => "Sharp, larger, flat colours and no background, then traced into an SVG",
            Self::Own => "You write what the AI should do",
        }
    }

    /// Added to the name of the new file.
    pub fn ending(self) -> &'static str {
        match self {
            Self::Background => "AI no background",
            Self::CleanCutout => "AI clean, no background",
            Self::Upscale => "AI upscaled",
            Self::Clean => "AI clean-up",
            Self::Flat => "AI for vector",
            Self::Own => "AI edit",
        }
    }

    /// For the settings file.
    pub fn key(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::CleanCutout => "clean cutout",
            Self::Upscale => "upscale",
            Self::Clean => "clean",
            Self::Flat => "flat",
            Self::Own => "own",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|task| task.key() == key)
    }
}

/// How large the answer is, on its long side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    One,
    Two,
    Four,
    Eight,
}

impl Size {
    pub const ALL: [Self; 4] = [Self::One, Self::Two, Self::Four, Self::Eight];

    pub fn name(self) -> &'static str {
        match self {
            Self::One => "1K",
            Self::Two => "2K",
            Self::Four => "4K",
            Self::Eight => "8K",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|size| size.name() == name)
    }

    /// Pixels on the long side, about.
    pub fn pixels(self) -> u32 {
        match self {
            Self::One => 1024,
            Self::Two => 2048,
            Self::Four => 4096,
            Self::Eight => 8192,
        }
    }

    /// How many output tokens one picture of this size is billed as.
    fn tokens(self) -> f64 {
        match self {
            Self::One => 1120.0,
            Self::Two => 1680.0,
            Self::Four => 3780.0,
            Self::Eight => 11340.0,
        }
    }
}

/// US dollars for a million tokens.
const INPUT_PER_M: f64 = 1.50;
const IMAGE_OUT_PER_M: f64 = 30.0;
const TEXT_OUT_PER_M: f64 = 7.50;
/// What a picture that is sent in, a prompt and the model's thinking usually come to, in
/// tokens. Measured on real requests.
const INPUT_TOKENS: f64 = 1190.0;
const THINKING_TOKENS: f64 = 1200.0;

/// What one request is expected to cost, in US dollars.
/// The same for every task, as each one draws the picture again.
pub fn estimate(_task: Task, size: Size) -> f64 {
    (INPUT_TOKENS * INPUT_PER_M + size.tokens() * IMAGE_OUT_PER_M + THINKING_TOKENS * TEXT_OUT_PER_M) / 1e6
}

/// What an answer cost, in US dollars, from the tokens it says it used. Without those, the
/// list price of the picture it holds.
pub fn cost(answer: &Value, size: Size) -> f64 {
    let tokens = |key: &str| answer.pointer(&format!("/usage/{key}")).and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
    if answer.get("usage").is_some_and(Value::is_object) {
        let output = tokens("total_output_tokens");
        let by_kind = answer.pointer("/usage/output_tokens_by_modality").and_then(Value::as_array);
        let image = by_kind.map_or(output, |all| {
            let images = all.iter().filter(|m| m.get("modality").and_then(Value::as_str).is_some_and(|s| s.eq_ignore_ascii_case("image")));
            images.filter_map(|m| m.get("tokens").and_then(Value::as_f64)).sum()
        });
        let text = (output - image).max(0.0) + tokens("total_thought_tokens");
        return (tokens("total_input_tokens") * INPUT_PER_M + image * IMAGE_OUT_PER_M + text * TEXT_OUT_PER_M) / 1e6;
    }
    if pictures(answer).is_empty() { 0.0 } else { size.tokens() * IMAGE_OUT_PER_M / 1e6 }
}

/// The shapes the model can make, as width:height.
const RATIOS: [(u32, u32); 14] =
    [(1, 1), (1, 4), (1, 8), (2, 3), (3, 2), (3, 4), (4, 1), (4, 3), (4, 5), (5, 4), (8, 1), (9, 16), (16, 9), (21, 9)];

/// The shape closest to this one.
pub fn ratio(width: u32, height: u32) -> (u32, u32) {
    let wanted = (f64::from(width) / f64::from(height.max(1))).ln();
    let off = |&(w, h): &(u32, u32)| ((f64::from(w) / f64::from(h)).ln() - wanted).abs();
    RATIOS.into_iter().min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or((1, 1))
}

/// How large a picture of this size becomes when it is padded out to the shape, and where it
/// goes in that.
pub fn padded(width: u32, height: u32, (w, h): (u32, u32)) -> (u32, u32, u32, u32) {
    let (wide, high) = if u64::from(width) * u64::from(h) < u64::from(height) * u64::from(w) {
        ((f64::from(height) * f64::from(w) / f64::from(h)).round() as u32, height)
    } else {
        (width, (f64::from(width) * f64::from(h) / f64::from(w)).round() as u32)
    };
    (wide.max(width), high.max(height), (wide.max(width) - width) / 2, (high.max(height) - height) / 2)
}

/// The part of an answer of this size that holds the picture that was sent, without the
/// padding: left, top, width and height.
pub fn unpadded(answer: (u32, u32), padded: (u32, u32), picture: (u32, u32), at: (u32, u32)) -> (u32, u32, u32, u32) {
    let (sx, sy) = (f64::from(answer.0) / f64::from(padded.0), f64::from(answer.1) / f64::from(padded.1));
    let left = (f64::from(at.0) * sx).round() as u32;
    let top = (f64::from(at.1) * sy).round() as u32;
    let width = ((f64::from(picture.0) * sx).round() as u32).clamp(1, answer.0 - left.min(answer.0 - 1));
    let height = ((f64::from(picture.1) * sy).round() as u32).clamp(1, answer.1 - top.min(answer.1 - 1));
    (left, top, width, height)
}

/// What to ask for.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    pub task: Task,
    pub size: Size,
    /// The words that are in the logo, if they were typed.
    pub text: String,
    /// The picture has see-through parts already.
    pub see_through: bool,
    /// What the user wrote: the whole instruction for `Own`, else added at the end.
    pub extra: String,
    /// The result is made as large as the original again.
    pub keep_size: bool,
    /// A picture that shows what is wanted, such as a font, sent along with the one to change.
    pub reference: Option<std::path::PathBuf>,
}

const KEEP: &str = "Keep the exact design: the same shapes, outlines, colours, composition and lettering. \
                    Do not add, remove, move or restyle anything.";

/// Messy outlines make bad bleed, as the bleed carries the colour of the edge outwards.
const OUTLINES: &str = "Outlines and borders must be smooth and clean, the same thickness all the way round, \
                        with no gaps, wobbles or stray pixels.";

/// The words that go with the picture.
pub fn prompt(ask: &Ask) -> Option<String> {
    let reads = match ask.text.trim() {
        "" => String::new(),
        text => format!(" The text in it reads exactly: \"{text}\". Spell it exactly like that."),
    };
    let around = if ask.see_through { " Keep it isolated on a transparent background." } else { "" };
    let extra = ask.extra.trim();
    let also = if extra.is_empty() || ask.task == Task::Own { String::new() } else { format!(" Also: {extra}") };
    let words = match ask.task {
        // Google's own upscaling only adds pixels, so the picture is drawn again at the new size.
        Task::Upscale => format!(
            "Upscale this image to a much higher resolution. Redraw it as if it had been made at this size: \
             crisp sharp edges and fine clean detail, with no blur, no pixelation, no JPEG blocks and no noise. \
             Keep any texture, shading and gradients the artwork has.{around} {KEEP}{reads}"
        ),
        Task::Background => format!(
            "Remove only the background. Keep everything else exactly as it is, including glows, sparkles, \
             soft edges, outlines and any signature, isolated on a transparent background. {KEEP}{reads}"
        ),
        Task::CleanCutout => format!(
            "Improve the quality of this logo for printing and remove its background: sharp, clean edges and \
             lines, smooth even colours, no compression noise, no blur and no pixelation, isolated on a \
             transparent background. Keep glows and soft edges that belong to the logo. {OUTLINES} {KEEP}{reads}"
        ),
        Task::Clean => format!(
            "Improve the quality of this logo for printing: sharp, clean edges and lines, smooth even colours, \
             no compression noise, no blur and no pixelation. {OUTLINES}{around} {KEEP}{reads}"
        ),
        Task::Own => format!("{extra}{around}{reads}"),
        Task::Flat => format!(
            "Redraw this logo at this higher resolution as flat-colour artwork that is ready to be traced into a \
             vector: a few solid colours, crisp hard edges, no gradients, no glows, no blur and no noise, isolated on \
             a transparent background. {OUTLINES} Keep the same shapes, outlines, composition and lettering, and \
             keep the colours as close to the original as possible.{reads}"
        ),
    };
    let reference = match ask.reference {
        Some(_) => " A second picture is attached only as a reference for what the customer wants, such as a font or a look. \
                    Use it only as the instructions say. The result is the first picture, changed only as asked.",
        None => "",
    };
    Some(words + reference + &also)
}

/// Whether the answer should have see-through parts.
pub fn wants_see_through(ask: &Ask) -> bool {
    matches!(ask.task, Task::Background | Task::CleanCutout | Task::Flat) || ask.see_through
}

/// The request for this PNG. `shape` is the ratio it was padded out to.
pub fn body(ask: &Ask, png: &[u8], shape: (u32, u32), reference: Option<&[u8]>) -> String {
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    let mut input = vec![json!({"type": "image", "mime_type": "image/png", "data": data})];
    if let Some(reference) = reference {
        let data = base64::engine::general_purpose::STANDARD.encode(reference);
        input.push(json!({"type": "image", "mime_type": "image/png", "data": data}));
    }
    input.extend(prompt(ask).map(|text| json!({"type": "text", "text": text})));
    let mut format = json!({"type": "image", "image_size": ask.size.name(), "mime_type": "image/png"});
    let mut request = json!({"model": MODEL, "store": false, "input": input});
    format["aspect_ratio"] = json!(format!("{}:{}", shape.0, shape.1));
    format["background"] = json!(if wants_see_through(ask) { "transparent" } else { "opaque" });
    request["response_format"] = format;
    request.to_string()
}

/// The pictures in an answer, as the bytes of their files.
fn pictures(answer: &Value) -> Vec<Vec<u8>> {
    let steps = answer.get("steps").and_then(Value::as_array).into_iter().flatten();
    let outputs = steps.filter(|step| step.get("type").and_then(Value::as_str) == Some("model_output"));
    let blocks = outputs.filter_map(|step| step.get("content").and_then(Value::as_array)).flatten();
    let images = blocks.filter(|block| block.get("type").and_then(Value::as_str) == Some("image"));
    let data = images.filter_map(|block| block.get("data").and_then(Value::as_str));
    data.filter_map(|data| base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()).collect()
}

/// The first picture in an answer, or why there is none.
pub fn picture(answer: &Value) -> Result<Vec<u8>, String> {
    if let Some(first) = pictures(answer).into_iter().next() {
        return Ok(first);
    }
    let steps = answer.get("steps").and_then(Value::as_array).into_iter().flatten();
    let blocks = steps.filter_map(|step| step.get("content").and_then(Value::as_array)).flatten();
    let words: Vec<&str> = blocks.filter_map(|block| block.get("text").and_then(Value::as_str)).collect();
    let said = words.join(" ");
    let said = said.trim();
    Err(match said.is_empty() {
        true => "Google sent no picture back. It may not want to change this image".into(),
        false => format!("Google sent no picture back: {}", short(said, 200)),
    })
}

fn short(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.into(),
    }
}

/// What went wrong with an answer that isn't a success, and whether it is worth trying again.
pub fn problem(status: u16, body: &[u8]) -> (String, bool) {
    let text = String::from_utf8_lossy(body);
    let message = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.pointer("/error/message").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_default();
    let said = if message.is_empty() { String::new() } else { format!(": {}", short(&message, 200)) };
    match status {
        400 if message.contains("API key") => ("Google didn't accept the API key".into(), false),
        401 | 403 => (format!("Google didn't accept the API key ({status}){said}"), false),
        400 => (format!("Google refused the request{said}"), false),
        404 => (format!("Google doesn't know the model {MODEL} (404)"), false),
        429 => ("Google is busy or the spending limit was reached. Trying again".into(), true),
        500 | 502 | 503 | 504 => (format!("Google's service failed ({status}). Trying again"), true),
        _ => (format!("Google answered with an error ({status}){said}"), false),
    }
}

/// The dollar in Norwegian kroner, and its date, from Norges Bank's answer in CSV.
pub fn rate(csv: &str) -> Option<(f64, String)> {
    let mut lines = csv.lines().filter(|line| !line.trim().is_empty());
    let names: Vec<&str> = lines.next()?.split(';').collect();
    let values: Vec<&str> = lines.last()?.split(';').collect();
    let find = |name: &str| names.iter().position(|n| n.trim() == name).and_then(|at| values.get(at)).map(|v| v.trim());
    let rate: f64 = find("OBS_VALUE")?.replace(',', ".").parse().ok()?;
    let multiplier: i32 = find("UNIT_MULT").and_then(|v| v.parse().ok()).unwrap_or(0);
    let rate = rate / 10f64.powi(multiplier);
    let date = find("TIME_PERIOD").unwrap_or("").to_string();
    (rate.is_finite() && (2.0..50.0).contains(&rate)).then_some((rate, date))
}

pub const NORGES_BANK: &str = "https://data.norges-bank.no/api/data/EXR/B.USD.NOK.SP?format=csv&lastNObservations=1&locale=en";

/// Kroner, the way they are written in Norway.
pub fn kroner(kr: f64) -> String {
    format!("{:.2} kr", kr).replace('.', ",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_padded_to_a_shape_and_cut_back() {
        // A typical logo sheet, a little wider than tall.
        assert_eq!(ratio(1920, 1679), (5, 4));
        assert_eq!(ratio(1000, 1000), (1, 1));
        assert_eq!(ratio(3000, 1000), (21, 9));
        assert_eq!(ratio(100, 900), (1, 8));
        let (w, h, left, top) = padded(1920, 1679, (5, 4));
        assert_eq!((w, h, left, top), (2099, 1679, 89, 0));
        // The answer came back larger, as 2272 x 1817.
        let (x, y, width, height) = unpadded((2272, 1817), (w, h), (1920, 1679), (left, top));
        assert_eq!((x, y, height), (96, 0, 1817));
        assert!((f64::from(width) / f64::from(height) - 1920.0 / 1679.0).abs() < 0.002);
        // Taller than the shape is padded at the sides, wider at the top and bottom.
        assert_eq!(padded(1000, 700, (1, 1)), (1000, 1000, 0, 150));
    }

    #[test]
    fn requests_ask_for_what_was_chosen() {
        let ask = Ask { task: Task::Background, size: Size::Two, text: String::new(), see_through: false, extra: String::new(), keep_size: false, reference: None };
        let sent: Value = serde_json::from_str(&body(&ask, b"png", (5, 4), None)).unwrap();
        assert_eq!(sent["model"], MODEL);
        assert_eq!(sent["store"], false);
        assert_eq!(sent["response_format"]["background"], "transparent");
        assert_eq!(sent["response_format"]["aspect_ratio"], "5:4");
        assert_eq!(sent["response_format"]["mime_type"], "image/png");
        assert_eq!(sent["input"][0]["data"], "cG5n");
        assert!(sent["input"][1]["text"].as_str().unwrap().contains("transparent background"));
        // Mixed hints leave a fringe.
        assert!(!sent.to_string().contains("checkerboard") && !sent.to_string().contains("white background"));

        let upscale = Ask { task: Task::Upscale, size: Size::Four, ..ask.clone() };
        let sent: Value = serde_json::from_str(&body(&upscale, b"png", (5, 4), None)).unwrap();
        // Drawn again, not only made larger.
        assert!(sent.get("generation_config").is_none());
        assert!(sent["input"][1]["text"].as_str().unwrap().contains("Redraw"));
        assert_eq!(sent["response_format"]["aspect_ratio"], "5:4");
        assert_eq!(sent["response_format"]["image_size"], "4K");

        let both = Ask { task: Task::CleanCutout, ..ask.clone() };
        let sent: Value = serde_json::from_str(&body(&both, b"png", (1, 1), None)).unwrap();
        assert_eq!(sent["response_format"]["background"], "transparent");
        assert!(sent["input"][1]["text"].as_str().unwrap().contains("remove its background"));
        assert_eq!(Task::from_key(Task::CleanCutout.key()), Some(Task::CleanCutout));
        // Made for vector: sharp, flat and on nothing.
        let vector = Ask { task: Task::Flat, ..ask.clone() };
        assert!(wants_see_through(&vector) && prompt(&vector).unwrap().contains("higher resolution"));

        let own = Ask { task: Task::Own, extra: "Make the outline even.".into(), ..ask.clone() };
        let sent: Value = serde_json::from_str(&body(&own, b"png", (1, 1), None)).unwrap();
        assert_eq!(sent["input"][1]["text"], "Make the outline even.");
        let more = Ask { task: Task::Clean, extra: "Keep the shine.".into(), ..ask.clone() };
        assert!(prompt(&more).unwrap().ends_with(" Also: Keep the shine."));
        assert!(prompt(&more).unwrap().contains("same thickness all the way round"));

        // A reference picture goes second, before the words, which say what it is.
        let with = Ask { task: Task::Clean, extra: "Use the font of the reference.".into(), reference: Some("ref.png".into()), ..ask.clone() };
        let sent: Value = serde_json::from_str(&body(&with, b"png", (1, 1), Some(b"ref"))).unwrap();
        assert_eq!(sent["input"][1]["type"], "image");
        let words = sent["input"][2]["text"].as_str().unwrap();
        assert!(words.contains("second picture is attached only as a reference") && words.ends_with("Also: Use the font of the reference."), "{words}");

        let clean = Ask { task: Task::Clean, text: "TEST SHOP".into(), ..ask };
        let sent: Value = serde_json::from_str(&body(&clean, b"png", (1, 1), None)).unwrap();
        assert_eq!(sent["response_format"]["background"], "opaque");
        assert!(sent["input"][1]["text"].as_str().unwrap().contains("\"TEST SHOP\""));
    }

    #[test]
    fn costs_come_from_the_tokens_used() {
        // From a real answer to a request to remove a background at 2K.
        let answer = json!({"usage": {"total_input_tokens": 1185, "total_output_tokens": 1680,
            "output_tokens_by_modality": [{"modality": "image", "tokens": 1680}], "total_thought_tokens": 1215}});
        assert!((cost(&answer, Size::Two) - 0.0613).abs() < 0.0001);
        assert!((estimate(Task::Background, Size::Two) - 0.0612).abs() < 0.001);
        assert!((estimate(Task::Upscale, Size::Four) - 0.1243).abs() < 0.002);
        assert_eq!(cost(&json!({}), Size::Two), 0.0);
        assert_eq!(kroner(0.6134), "0,61 kr");
    }

    #[test]
    fn answers_and_problems_are_understood() {
        let answer = json!({"steps": [{"type": "thought"}, {"type": "model_output", "content": [{"type": "image", "data": "cG5n"}]}]});
        assert_eq!(picture(&answer).unwrap(), b"png");
        let refused = json!({"steps": [{"type": "model_output", "content": [{"type": "text", "text": "I can't help with that."}]}]});
        assert!(picture(&refused).unwrap_err().contains("I can't help"));
        assert!(problem(429, b"{}").1);
        assert!(problem(503, b"").1);
        let bad_key = br#"{"error": {"code": 400, "message": "API key not valid. Please pass a valid API key."}}"#;
        assert_eq!(problem(400, bad_key), ("Google didn't accept the API key".into(), false));
        assert!(!problem(400, b"{}").1);
    }

    #[test]
    fn the_rate_is_read_from_norges_bank() {
        let csv = "FREQ;Frequency;BASE_CUR;Base Currency;QUOTE_CUR;Quote Currency;TENOR;Tenor;DECIMALS;CALCULATED;UNIT_MULT;Unit Multiplier;COLLECTION;Collection Indicator;TIME_PERIOD;OBS_VALUE\n\
                   B;Business;USD;US dollar;NOK;Norwegian krone;SP;Spot;4;false;0;Units;C;ECB concertation time 14:15 CET;2026-12-14;10.0144\n";
        assert_eq!(rate(csv), Some((10.0144, "2026-12-14".into())));
        assert_eq!(rate("nonsense"), None);
    }
}
