//! A bench for Image to vector: made-up logos are drawn as pictures at several sizes,
//! traced, and the result is compared with the drawing they came from.
//!
//! Run it with `cargo test --release vector_bench -- --ignored --nocapture`. Set
//! BENCH_OUT to a folder to get pictures of each one: the drawing, the picture that was
//! traced, the result, and where they differ.

use std::sync::Arc;

use rayon::prelude::*;

use crate::vector::{Choices, prepare};

/// Made-up logos, each in its own units.
const LOGOS: &[(&str, &str)] = &[
    (
        "badge",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 400">
  <circle cx="200" cy="200" r="180" fill="#1d3461"/>
  <circle cx="200" cy="200" r="150" fill="none" stroke="#f2b134" stroke-width="10"/>
  <polygon fill="#f2b134" points="200,70 221,135 290,135 234,175 255,240 200,200 145,240 166,175 110,135 179,135"/>
  <text x="200" y="320" font-family="Arial Black, Arial" font-weight="900" font-size="64" fill="#ffffff" text-anchor="middle">ACME</text>
</svg>"##,
    ),
    (
        "serif",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 520 160">
  <text x="260" y="95" font-family="Georgia, Times New Roman" font-size="78" fill="#8c1c13" text-anchor="middle">Bakeri Nord</text>
  <rect x="60" y="118" width="400" height="3" fill="#8c1c13"/>
  <text x="260" y="148" font-family="Georgia, Times New Roman" font-size="20" letter-spacing="6" fill="#3a3a3a" text-anchor="middle">SIDEN 1952</text>
</svg>"##,
    ),
    (
        "sharp",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 480 240">
  <polygon points="20,220 110,20 200,220" fill="#e63946"/>
  <rect x="235" y="45" width="110" height="110" fill="#1d3557" transform="rotate(45 290 100)"/>
  <polyline points="370,40 420,90 370,140" fill="none" stroke="#2a9d8f" stroke-width="22" stroke-linejoin="miter"/>
  <polyline points="410,40 460,90 410,140" fill="none" stroke="#2a9d8f" stroke-width="22" stroke-linejoin="miter"/>
  <text x="300" y="228" font-family="Impact, Arial Black" font-size="72" fill="#1d3557" text-anchor="middle">MAX</text>
</svg>"##,
    ),
    (
        "pill",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 440 180">
  <rect x="10" y="10" width="420" height="160" rx="80" fill="#ffd60a"/>
  <rect x="40" y="40" width="360" height="100" rx="50" fill="#111111"/>
  <text x="220" y="112" font-family="Arial" font-weight="700" font-size="62" fill="#ffd60a" text-anchor="middle">Taxi 24</text>
</svg>"##,
    ),
    (
        "overlap",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 420 360">
  <circle cx="150" cy="140" r="110" fill="#ef476f"/>
  <circle cx="270" cy="140" r="110" fill="#06d6a0"/>
  <circle cx="210" cy="240" r="110" fill="#118ab2"/>
  <circle cx="210" cy="175" r="28" fill="#ffffff"/>
  <circle cx="60" cy="320" r="9" fill="#073b4c"/>
  <circle cx="90" cy="320" r="6" fill="#073b4c"/>
  <circle cx="112" cy="320" r="4" fill="#073b4c"/>
</svg>"##,
    ),
    (
        "swoosh",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 500 220">
  <path d="M20,150 C120,210 300,190 480,40 C330,150 160,170 60,120 Z" fill="#fb8500"/>
  <text x="250" y="110" font-family="Arial" font-style="italic" font-weight="700" font-size="84" fill="#023047" text-anchor="middle">Sport</text>
</svg>"##,
    ),
    (
        "thin",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 240">
  <rect x="20" y="20" width="360" height="200" fill="none" stroke="#264653" stroke-width="2"/>
  <rect x="30" y="30" width="340" height="180" fill="none" stroke="#264653" stroke-width="1.2"/>
  <line x1="60" y1="150" x2="340" y2="150" stroke="#e76f51" stroke-width="3"/>
  <text x="200" y="120" font-family="Arial" font-weight="700" font-size="48" fill="#264653" text-anchor="middle">NORDIC</text>
  <text x="200" y="185" font-family="Arial" font-size="15" letter-spacing="4" fill="#264653" text-anchor="middle">EST. 1998 · OSLO</text>
  <circle cx="80" cy="185" r="3" fill="#e76f51"/>
  <circle cx="320" cy="185" r="3" fill="#e76f51"/>
</svg>"##,
    ),
    (
        "script",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 460 200">
  <text x="230" y="130" font-family="Segoe Script, Brush Script MT, cursive" font-size="96" fill="#6a040f" text-anchor="middle">Kafé</text>
  <path d="M90,160 Q230,190 370,160" fill="none" stroke="#6a040f" stroke-width="5" stroke-linecap="round"/>
</svg>"##,
    ),
    (
        "stripes",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 260">
  <rect x="20" y="20" width="360" height="40" fill="#003049"/>
  <rect x="20" y="66" width="360" height="40" fill="#d62828"/>
  <rect x="20" y="110" width="360" height="40" fill="#f77f00"/>
  <rect x="20" y="153" width="360" height="40" fill="#fcbf49"/>
  <rect x="20" y="198" width="360" height="40" fill="#003049"/>
</svg>"##,
    ),
    (
        "gear",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 400">
  <path fill="#4a4e69" fill-rule="evenodd" d="M200,40 L222,40 L228,78 L258,90 L290,66 L306,82 L282,114 L294,144 L332,150 L332,172 L294,178 L282,208 L306,240 L290,256 L258,232 L228,244 L222,282 L200,282 L194,244 L164,232 L132,256 L116,240 L140,208 L128,178 L90,172 L90,150 L128,144 L140,114 L116,82 L132,66 L164,90 L194,78 Z M211,111 A50,50 0 1,0 211.1,111 Z" transform="translate(-11,39)"/>
  <rect x="150" y="345" width="100" height="16" rx="8" fill="#c9ada7"/>
</svg>"##,
    ),
    (
        "rounded",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 240">
  <rect x="10" y="10" width="80" height="80" rx="2" fill="#5e548e"/>
  <rect x="110" y="10" width="80" height="80" rx="5" fill="#5e548e"/>
  <rect x="210" y="10" width="80" height="80" rx="10" fill="#5e548e"/>
  <rect x="310" y="10" width="80" height="80" rx="20" fill="#5e548e"/>
  <rect x="10" y="120" width="180" height="50" rx="25" fill="#e07a5f"/>
  <rect x="210" y="120" width="180" height="50" rx="4" fill="#3d405b"/>
  <rect x="10" y="190" width="380" height="40" rx="8" fill="#81b29a"/>
</svg>"##,
    ),
    (
        "icons",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 420 140" fill="none" stroke="#14213d" stroke-width="7" stroke-linecap="round" stroke-linejoin="round">
  <path d="M20,70 L70,25 L120,70 M35,58 L35,115 L105,115 L105,58 M60,115 L60,85 L80,85 L80,115"/>
  <path d="M150,72 L180,102 L240,38"/>
  <circle cx="310" cy="65" r="38"/>
  <path d="M310,40 L310,65 L330,78"/>
  <path d="M370,30 L400,30 M370,65 L400,65 M370,100 L400,100" stroke="#fca311" stroke-width="5"/>
</svg>"##,
    ),
    (
        "touching",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 420 260">
  <polygon points="0,0 260,0 160,260 0,260" fill="#c1121f"/>
  <polygon points="260,0 420,0 420,260 160,260" fill="#003049"/>
  <circle cx="330" cy="90" r="60" fill="#fdf0d5"/>
  <circle cx="330" cy="90" r="42" fill="#669bbc"/>
  <circle cx="330" cy="90" r="24" fill="#c1121f"/>
  <text x="85" y="150" font-family="Arial" font-weight="700" font-size="54" fill="#fdf0d5" text-anchor="middle">RØD</text>
</svg>"##,
    ),
    (
        "smalltext",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 200">
  <text x="20" y="40" font-family="Arial" font-weight="700" font-size="28" fill="#222">Bold heading 28</text>
  <text x="20" y="75" font-family="Arial" font-size="18" fill="#222">Regular text at eighteen, gjpq</text>
  <text x="20" y="102" font-family="Georgia" font-size="14" fill="#222">Serif text at fourteen with fine feet</text>
  <text x="20" y="124" font-family="Arial" font-size="11" fill="#222">Small print at eleven: 0123456789 @ www.example.no</text>
  <text x="20" y="160" font-family="Arial Narrow, Arial" font-weight="700" font-size="30" letter-spacing="-1" fill="#d00000">TIGHT LETTERS</text>
  <text x="20" y="188" font-family="Courier New" font-size="16" fill="#3a0ca3">mono % &amp; # ( ) { }</text>
</svg>"##,
    ),
    (
        "fine",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 220">
  <g stroke="#1b263b">
    <line x1="20" y1="20" x2="380" y2="20" stroke-width="0.6"/>
    <line x1="20" y1="35" x2="380" y2="35" stroke-width="1"/>
    <line x1="20" y1="50" x2="380" y2="50" stroke-width="1.6"/>
    <line x1="20" y1="65" x2="380" y2="70" stroke-width="1"/>
    <line x1="20" y1="90" x2="380" y2="130" stroke-width="2"/>
  </g>
  <g fill="#e63946">
    <circle cx="40" cy="170" r="1.5"/><circle cx="60" cy="170" r="2.5"/><circle cx="80" cy="170" r="4"/><circle cx="105" cy="170" r="6"/>
  </g>
  <rect x="150" y="150" width="100" height="50" fill="#457b9d"/>
  <rect x="160" y="160" width="80" height="1" fill="#ffffff"/>
  <rect x="160" y="170" width="80" height="2" fill="#ffffff"/>
  <rect x="160" y="182" width="80" height="3" fill="#ffffff"/>
  <path d="M280,200 L300,150 L320,200 M330,200 L350,150 L370,200" fill="none" stroke="#2a9d8f" stroke-width="3"/>
</svg>"##,
    ),
    (
        "emblem",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 360 360">
  <path d="M180,15 L330,70 L310,230 Q290,300 180,345 Q70,300 50,230 L30,70 Z" fill="#2b2d42"/>
  <path d="M180,40 L305,85 L288,222 Q270,282 180,320 Q90,282 72,222 L55,85 Z" fill="none" stroke="#edf2f4" stroke-width="5"/>
  <path d="M120,200 Q180,90 240,200 Q180,170 120,200 Z" fill="#ef233c"/>
  <circle cx="180" cy="135" r="14" fill="#edf2f4"/>
  <text x="180" y="265" font-family="Georgia" font-weight="700" font-size="34" fill="#edf2f4" text-anchor="middle">FALK</text>
</svg>"##,
    ),
];

/// The longest side of the pictures that are traced.
const SIZES: [u32; 4] = [600, 1000, 1600, 2400];
/// The result is compared at this many times the size of the picture.
const LARGER: f32 = 2.0;
/// Differences in colour smaller than this are the inks, not the shapes.
const INKS: f32 = 0.1;
/// Pixels this close to an edge of the drawing count for how far the edges are off.
const BAND: u16 = 4;

fn options() -> resvg::usvg::Options<'static> {
    let mut options = resvg::usvg::Options::default();
    options.fontdb_mut().load_system_fonts();
    options
}

/// The drawing as a picture of this size, with its colours not mixed with how much
/// there is of them.
fn render(tree: &resvg::usvg::Tree, w: u32, h: u32) -> image::RgbaImage {
    let size = tree.size();
    let mut canvas = tiny_skia::Pixmap::new(w, h).unwrap();
    let transform = tiny_skia::Transform::from_scale(w as f32 / size.width(), h as f32 / size.height());
    resvg::render(tree, transform, &mut canvas.as_mut());
    let mut pixels = canvas.take();
    for p in pixels.chunks_mut(4) {
        let a = u16::from(p[3]);
        if a > 0 && a < 255 {
            for v in &mut p[..3] {
                *v = ((u16::from(*v) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    image::RgbaImage::from_raw(w, h, pixels).unwrap()
}

/// On white, as JPEG of this quality.
fn as_jpeg(picture: &image::RgbaImage, quality: u8) -> image::RgbaImage {
    let on_white = image::RgbImage::from_fn(picture.width(), picture.height(), |x, y| {
        let p = picture.get_pixel(x, y).0;
        let a = f32::from(p[3]) / 255.0;
        image::Rgb(std::array::from_fn(|i| (f32::from(p[i]) * a + 255.0 * (1.0 - a)).round() as u8))
    });
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality).encode_image(&on_white).unwrap();
    image::load_from_memory(&bytes).unwrap().to_rgba8()
}

/// On white, from 0 to 1.
fn on_white(p: [u8; 4]) -> [f32; 3] {
    let a = f32::from(p[3]) / 255.0;
    std::array::from_fn(|i| f32::from(p[i]) / 255.0 * a + (1.0 - a))
}

pub struct Score {
    /// How far the edges are off, on average, in pixels of the result.
    pub offset: f64,
    /// Pixels that are clearly wrong further than BAND pixels from any edge of the drawing:
    /// lost or added details, and wrong colours. Per thousand pixels of the logo.
    pub blunders: f64,
    /// Pixels that are clearly wrong, not just an edge a little off: rounded corners,
    /// melted letters. Per hundred pixels of edge.
    pub bad: f64,
    pub segments: usize,
    pub colours: usize,
}

/// Compares the result with the drawing, both on white.
fn score(truth: &image::RgbaImage, made: &[[f32; 3]], segments: usize, colours: usize) -> (Score, Vec<f32>) {
    let (w, h) = (truth.width() as usize, truth.height() as usize);
    // As printed, as the result can't have colours that ink can't print either.
    let printed = |p: [f32; 3]| crate::preview::screen(crate::vector::ink_from_rgb(p)).map(|v| v / 255.0);
    let mut known = std::collections::HashMap::new();
    let truth: Vec<[f32; 3]> = truth
        .pixels()
        .map(|p| *known.entry(p.0).or_insert_with(|| printed(on_white(p.0))))
        .collect();
    let apart = |a: [f32; 3], b: [f32; 3]| (0..3).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max);
    let wrong: Vec<f32> = truth.par_iter().zip(made).map(|(&t, &m)| ((apart(t, m) - INKS) / (1.0 - INKS)).max(0.0)).collect();
    // Where the drawing has an edge, and how far each pixel is from one.
    let edge: Vec<bool> = (0..w * h)
        .into_par_iter()
        .map(|at| {
            let (x, y) = (at % w, at / w);
            let near = [(x + 1 < w).then(|| at + 1), (y + 1 < h).then(|| at + w)];
            near.into_iter().flatten().any(|other| apart(truth[at], truth[other]) > 0.2)
        })
        .collect();
    let length = edge.iter().filter(|&&e| e).count().max(1);
    let mut far = vec![u16::MAX; w * h];
    for (at, &e) in edge.iter().enumerate() {
        if e {
            far[at] = 0;
        }
    }
    for _ in 0..1 {
        for y in 0..h {
            for x in 0..w {
                let at = y * w + x;
                if x > 0 {
                    far[at] = far[at].min(far[at - 1].saturating_add(1));
                }
                if y > 0 {
                    far[at] = far[at].min(far[at - w].saturating_add(1));
                }
            }
        }
        for y in (0..h).rev() {
            for x in (0..w).rev() {
                let at = y * w + x;
                if x + 1 < w {
                    far[at] = far[at].min(far[at + 1].saturating_add(1));
                }
                if y + 1 < h {
                    far[at] = far[at].min(far[at + w].saturating_add(1));
                }
            }
        }
    }
    let logo = truth.iter().filter(|t| apart(**t, [1.0; 3]) > 0.1).count().max(1);
    let near_edge: f64 = wrong.iter().zip(&far).filter(|(_, f)| **f <= BAND).map(|(v, _)| f64::from(*v)).sum();
    let blunders = wrong.iter().zip(&far).filter(|(v, f)| **f > BAND && **v > 0.4).count();
    let score = Score {
        offset: near_edge / length as f64,
        blunders: blunders as f64 * 1000.0 / logo as f64,
        bad: wrong.iter().filter(|v| **v > 0.6).count() as f64 * 100.0 / length as f64,
        segments,
        colours,
    };
    (score, wrong)
}

fn save(to: &std::path::Path, parts: &[&image::RgbaImage]) {
    // Above each other, so that they can be looked at in full.
    let (w, h) = (parts.iter().map(|p| p.width()).max().unwrap(), parts.iter().map(|p| p.height()).sum::<u32>() + 10 * parts.len() as u32);
    let mut all = image::RgbaImage::from_pixel(w, h, image::Rgba([90, 90, 90, 255]));
    let mut top = 0;
    for part in parts {
        for (x, y, p) in part.enumerate_pixels() {
            let [r, g, b] = on_white(p.0).map(|v| (v * 255.0) as u8);
            all.put_pixel(x, top + y, image::Rgba([r, g, b, 255]));
        }
        top += part.height() + 10;
    }
    all.save(to).unwrap();
}

/// Traces each logo at each size, and gives the scores.
pub fn run(only: Option<&str>, out: Option<&std::path::Path>) -> Vec<(String, Score)> {
    let options = Arc::new(options());
    let mut cases = Vec::new();
    for &(name, svg) in LOGOS.iter().filter(|(name, _)| only.is_none_or(|only| only.split(',').any(|o| o == *name))) {
        let sizes: Vec<u32> = match std::env::var("BENCH_SIZES") {
            Ok(sizes) => sizes.split(',').filter_map(|s| s.parse().ok()).collect(),
            Err(_) => SIZES.to_vec(),
        };
        for &size in &sizes {
            for jpeg in [false, true] {
                cases.push((name, svg, size, jpeg));
            }
        }
    }
    cases
        .par_iter()
        .map(|&(name, svg, size, jpeg)| {
            let tree = resvg::usvg::Tree::from_str(svg, &options).unwrap();
            let ratio = tree.size().height() / tree.size().width();
            let (w, h) = if ratio <= 1.0 { (size, (size as f32 * ratio).round() as u32) } else { ((size as f32 / ratio).round() as u32, size) };
            let picture = render(&tree, w, h);
            let picture = if jpeg { as_jpeg(&picture, 80) } else { picture };
            let source = prepare(picture.clone(), 300.0);
            let mut choices = Choices::new(&source, 0.0);
            choices.width = w as f32 * LARGER / 300.0 * 25.4;
            let drawing = source.draw(&choices);
            let sheet = drawing.to_sheet();
            let made: Vec<[f32; 3]> = sheet
                .pixels
                .par_iter()
                .map(|p| {
                    let front = crate::preview::screen([p[0], p[1], p[2], p[3]]).map(|v| v / 255.0);
                    let a = f32::from(p[4]) / 255.0;
                    front.map(|v| v * a + (1.0 - a))
                })
                .collect();
            let truth = render(&tree, drawing.width as u32, drawing.height as u32);
            let segments = drawing.layers.iter().flat_map(|l| &l.shapes).map(|s| s.segments.len()).sum();
            let (score, wrong) = score(&truth, &made, segments, drawing.layers.len());
            let label = format!("{name} {size}{}", if jpeg { " jpeg" } else { "" });
            if let Some(out) = out {
                let made = image::RgbaImage::from_fn(drawing.width as u32, drawing.height as u32, |x, y| {
                    let m = made[y as usize * drawing.width + x as usize];
                    image::Rgba([0, 1, 2].map(|i| (m[i] * 255.0) as u8).into_iter().chain([255]).collect::<Vec<_>>().try_into().unwrap())
                });
                let wrong = image::RgbaImage::from_fn(drawing.width as u32, drawing.height as u32, |x, y| {
                    let v = (wrong[y as usize * drawing.width + x as usize] * 255.0) as u8;
                    image::Rgba([255, 255 - v, 255 - v, 255])
                });
                let input = image::imageops::resize(&picture, drawing.width as u32, drawing.height as u32, image::imageops::FilterType::Nearest);
                save(&out.join(format!("{}.png", label.replace(' ', "_"))), &[&truth, &input, &made, &wrong]);
                save(&out.join(format!("{}_made.png", label.replace(' ', "_"))), &[&made]);
                save(&out.join(format!("{}_input.png", label.replace(' ', "_"))), &[&input]);
            }
            (label, score)
        })
        .collect()
}

/// Prints the scores, and their averages by size.
pub fn report(scores: &[(String, Score)]) {
    println!("{:<22} {:>7} {:>7} {:>9} {:>9} {:>7}", "case", "offset", "bad", "blunders", "segments", "colours");
    for (label, s) in scores {
        println!("{label:<22} {:>7.3} {:>7.2} {:>9.2} {:>9} {:>7}", s.offset, s.bad, s.blunders, s.segments, s.colours);
    }
    let mut sizes: Vec<u32> = scores.iter().filter_map(|(label, _)| label.split(' ').nth(1)?.parse().ok()).collect();
    sizes.sort();
    sizes.dedup();
    for size in sizes {
        for jpeg in [false, true] {
            let these: Vec<&Score> = scores
                .iter()
                .filter(|(label, _)| {
                    let parts: Vec<&str> = label.split(' ').collect();
                    parts[1] == size.to_string() && (parts.len() == 3) == jpeg
                })
                .map(|(_, s)| s)
                .collect();
            if these.is_empty() {
                continue;
            }
            let mean = |f: &dyn Fn(&Score) -> f64| these.iter().map(|s| f(s)).sum::<f64>() / these.len() as f64;
            println!(
                "MEAN {size:>4}{:<5} offset {:.3}  bad {:.2}  blunders {:.2}  segments {:.0}",
                if jpeg { " jpeg" } else { "" },
                mean(&|s| s.offset),
                mean(&|s| s.bad),
                mean(&|s| s.blunders),
                mean(&|s| s.segments as f64)
            );
        }
    }
    let all = |f: &dyn Fn(&Score) -> f64| scores.iter().map(|(_, s)| f(s)).sum::<f64>() / scores.len().max(1) as f64;
    println!("ALL offset {:.3}  bad {:.2}  blunders {:.2}  segments {:.0}", all(&|s| s.offset), all(&|s| s.bad), all(&|s| s.blunders), all(&|s| s.segments as f64));
}

#[test]
#[ignore = "takes a while; run it when changing how images are traced"]
fn vector_bench() {
    let out = std::env::var("BENCH_OUT").ok().map(std::path::PathBuf::from);
    if let Some(out) = &out {
        std::fs::create_dir_all(out).unwrap();
    }
    let only = std::env::var("BENCH_ONLY").ok();
    let scores = run(only.as_deref(), out.as_deref());
    report(&scores);
}


/// Traces one drawing, set in SHAPE, of SIZE pixels across, and prints its path in
/// pixels of the picture.
#[test]
#[ignore = "for looking at one shape"]
fn one_shape() {
    let svg = std::env::var("SHAPE").unwrap();
    let size: u32 = std::env::var("SIZE").ok().and_then(|v| v.parse().ok()).unwrap_or(600);
    let tree = resvg::usvg::Tree::from_str(&svg, &options()).unwrap();
    let h = (size as f32 * tree.size().height() / tree.size().width()).round() as u32;
    let source = prepare(render(&tree, size, h), 300.0);
    let times = source.image.width as f64 / f64::from(size);
    let mut choices = Choices::new(&source, 0.0);
    choices.width = size as f32 / 300.0 * 25.4;
    let drawing = source.draw(&choices);
    let at = |p: crate::trace::Point| p.map(|v| (v / drawing.scale / times * 100.0).round() / 100.0);
    for layer in &drawing.layers {
        for shape in &layer.shapes {
            println!("shape from {:?}", at(shape.start));
            for segment in &shape.segments {
                match *segment {
                    crate::trace::Segment::Line(p) => println!("   line {:?}", at(p)),
                    crate::trace::Segment::Curve(a, b, p) => println!("   curve {:?} {:?} {:?}", at(a), at(b), at(p)),
                }
            }
        }
    }
}
