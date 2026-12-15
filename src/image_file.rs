//! Opens PNG, JPG and other image files, as an image or as a print sheet.

use std::{io::Cursor, path::Path};

use image::{
    DynamicImage, GrayImage, ImageDecoder, ImageReader, Limits, RgbaImage,
    imageops::{self, FilterType},
    metadata::Orientation,
};
use rayon::prelude::*;

use crate::{
    edit::{self, Edits},
    preview::screen,
    sheet::{DPI, Sheet},
    vector::ink_from_rgb,
};

/// Endings of the files that can be opened.
pub const KINDS: [&str; 11] = ["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp", "svg", "heic", "heif"];

pub fn is_image(file: &Path) -> bool {
    file.extension().is_some_and(|kind| KINDS.iter().any(|known| kind.eq_ignore_ascii_case(known)))
}

/// PDFs, and Illustrator files, which have a PDF inside.
pub fn is_pdf(file: &Path) -> bool {
    file.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("pdf") || kind.eq_ignore_ascii_case("ai"))
}

fn is_svg(file: &Path) -> bool {
    file.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("svg"))
}

/// Draws an SVG drawing at the usual pixels per inch, on nothing.
fn open_svg(file: &Path, bytes: &[u8]) -> Result<Opened, String> {
    let failed = |why: String| format!("Can't open this SVG ({why})");
    let mut options = resvg::usvg::Options { resources_dir: file.parent().map(Path::to_path_buf), ..Default::default() };
    options.fontdb_mut().load_system_fonts();
    let tree = resvg::usvg::Tree::from_data(bytes, &options).map_err(|e| failed(e.to_string()))?;
    let size = tree.size();
    // Its own units are 96 to the inch.
    let mut scale = DPI as f32 / 96.0;
    let pixels = f64::from(size.width() * scale) * f64::from(size.height() * scale);
    if pixels > MOST as f64 {
        scale *= (MOST as f64 / pixels).sqrt() as f32;
    }
    let (w, h) = (((size.width() * scale).ceil() as u32).max(1), ((size.height() * scale).ceil() as u32).max(1));
    let mut canvas = tiny_skia::Pixmap::new(w, h).ok_or_else(|| failed("it has no size".into()))?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut canvas.as_mut());
    // The drawing has its colours mixed with how much there is of them.
    let mut pixels = canvas.take();
    pixels.par_chunks_mut(4).for_each(|p| {
        let a = u16::from(p[3]);
        if a > 0 && a < 255 {
            for v in &mut p[..3] {
                *v = ((u16::from(*v) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    });
    let pixels = RgbaImage::from_raw(w, h, pixels).ok_or_else(|| failed("bad size".into()))?;
    let dpi = f64::from(scale) * 96.0;
    Ok(Opened { pixels, inks: false, opacity: None, dpi, profile: None })
}

/// Most pixels an image can have.
const MOST: u64 = 300_000_000;
/// Room around artwork that comes close to the edge: the widest bleed, in
/// millimetres.
const ROOM: f64 = 5.0;

/// An image the way it is in its file.
pub struct Opened {
    /// Red, green, blue and opacity, or cyan, magenta, yellow and black.
    pub pixels: RgbaImage,
    pub inks: bool,
    /// How much of every pixel there is when it has inks, if a background was taken away.
    pub opacity: Option<GrayImage>,
    /// Pixels per inch on paper.
    pub dpi: f64,
    /// The colour profile that goes with red, green and blue.
    pub profile: Option<Vec<u8>>,
}

/// An image with what was done to it.
pub fn open(file: &Path) -> Result<Opened, String> {
    let mut opened = open_plain(file)?;
    opened.edit(&edit::of(file));
    Ok(opened)
}

/// An image as it is in its file.
pub fn open_plain(file: &Path) -> Result<Opened, String> {
    let failed = |why: String| format!("Can't open this image ({why})");
    let bytes = std::fs::read(file).map_err(|e| failed(e.to_string()))?;
    if is_svg(file) {
        return open_svg(file, &bytes);
    }
    if crate::heic::is_heic(file) {
        let (pixels, dpi) = crate::heic::open(file)?;
        let (w, h) = pixels.dimensions();
        if u64::from(w) * u64::from(h) > MOST {
            return Err(format!("This image is too large ({w} x {h} pixels)"));
        }
        return Ok(Opened { pixels, inks: false, opacity: None, dpi: real_dpi(dpi), profile: None });
    }
    let reader = || ImageReader::new(Cursor::new(&bytes)).with_guessed_format().map_err(|e| failed(e.to_string()));
    let (w, h) = reader()?.into_dimensions().map_err(|e| failed(e.to_string()))?;
    if u64::from(w) * u64::from(h) > MOST {
        return Err(format!("This image is too large ({w} x {h} pixels)"));
    }
    let mut reader = reader()?;
    reader.limits(Limits::no_limits());
    let format = reader.format();
    let mut decoder = reader.into_decoder().map_err(|e| failed(e.to_string()))?;
    let turn = decoder.orientation().unwrap_or(Orientation::NoTransforms);

    let is_rgb = |profile: &Vec<u8>| profile.get(16..20) == Some(b"RGB ");
    let profile = decoder.icc_profile().ok().flatten().filter(is_rgb);

    // Images with inks keep exactly those.
    let inks = match format {
        Some(image::ImageFormat::Jpeg) => jpeg_inks(&bytes),
        Some(image::ImageFormat::Tiff) => tiff_inks(&bytes),
        _ => None,
    };
    let inks = inks.filter(|inks| inks.len() == w as usize * h as usize * 4);
    let is_inks = inks.is_some();
    let mut picture = match inks {
        Some(inks) => DynamicImage::ImageRgba8(RgbaImage::from_raw(w, h, inks).expect("the size was checked")),
        None => DynamicImage::from_decoder(decoder).map_err(|e| failed(e.to_string()))?,
    };
    picture.apply_orientation(turn);
    Ok(Opened { pixels: picture.into_rgba8(), inks: is_inks, opacity: None, dpi: real_dpi(dpi(&bytes)), profile })
}

fn jpeg_inks(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = jpeg_decoder::Decoder::new(bytes);
    decoder.read_info().ok()?;
    if decoder.info()?.pixel_format != jpeg_decoder::PixelFormat::CMYK32 {
        return None;
    }
    let mut inks = decoder.decode().ok()?;
    // Photoshop and others store inks the other way round, and then say they are
    // from Adobe. The decoder counts on that.
    if !from_adobe(bytes) {
        inks.par_iter_mut().for_each(|v| *v = 255 - *v);
    }
    Some(inks)
}

/// Whether a JPEG has Adobe's note about its colours, which comes before the
/// picture itself.
fn from_adobe(bytes: &[u8]) -> bool {
    let mut at = 2;
    while let Some(&[0xFF, kind, a, b]) = bytes.get(at..at + 4) {
        if kind == 0xDA {
            break;
        }
        if kind == 0xEE && bytes[at + 4..].starts_with(b"Adobe") {
            return true;
        }
        at += 2 + usize::from(u16::from_be_bytes([a, b]));
    }
    false
}

fn tiff_inks(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = tiff::decoder::Decoder::new(Cursor::new(bytes)).ok()?;
    if decoder.colortype().ok()? != tiff::ColorType::CMYK(8) {
        return None;
    }
    match decoder.read_image().ok()? {
        tiff::decoder::DecodingResult::U8(inks) => Some(inks),
        _ => None,
    }
}

/// Images from a screen say 72 or 96, which means nothing on paper. They are
/// printed like everything else.
fn real_dpi(found: Option<f64>) -> f64 {
    found.filter(|dpi| (149.0..=2500.0).contains(dpi)).unwrap_or(DPI)
}

/// The pixels per inch that an image says it has.
fn dpi(bytes: &[u8]) -> Option<f64> {
    let number = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let find = |what: &[u8]| bytes[..bytes.len().min(200_000)].windows(what.len()).position(|part| part == what);
    if bytes.starts_with(b"\x89PNG") {
        // Pixels per metre, if the unit is 1.
        let at = find(b"pHYs")? + 4;
        return (bytes.get(at + 8) == Some(&1)).then_some(f64::from(number(at)?) * 0.0254);
    }
    if bytes.starts_with(b"\xFF\xD8") {
        // What Photoshop writes, in 65536ths.
        if let Some(at) = find(b"8BIM\x03\xED\0\0") {
            return Some(f64::from(number(at + 12)?) / 65536.0);
        }
        let at = find(b"JFIF\0")?;
        let each = f64::from(number(at + 8)? >> 16);
        return match bytes.get(at + 7)? {
            1 => Some(each),
            2 => Some(each * 2.54),
            _ => None,
        };
    }
    if bytes.starts_with(b"II") || bytes.starts_with(b"MM") {
        use tiff::{decoder::ifd::Value, tags::Tag};
        let mut decoder = tiff::decoder::Decoder::new(Cursor::new(bytes)).ok()?;
        let each = match decoder.get_tag(Tag::XResolution).ok()? {
            Value::Rational(a, b) => f64::from(a) / f64::from(b),
            _ => return None,
        };
        let centimetres = decoder.get_tag_u32(Tag::ResolutionUnit).is_ok_and(|unit| unit == 3);
        return Some(if centimetres { each * 2.54 } else { each });
    }
    None
}

/// Changes the size without letting hidden colours of see-through pixels show.
pub fn resize(mut picture: RgbaImage, to: (u32, u32), inks: bool) -> RgbaImage {
    if picture.dimensions() == to {
        return picture;
    }
    if !inks {
        picture.par_pixels_mut().for_each(|pixel| {
            let part = f32::from(pixel.0[3]) / 255.0;
            pixel.0[..3].iter_mut().for_each(|v| *v = (f32::from(*v) * part + 0.5) as u8);
        });
    }
    let filter = if to.0 < picture.width() { FilterType::Triangle } else { FilterType::CatmullRom };
    let mut picture = imageops::resize(&picture, to.0, to.1, filter);
    if !inks {
        picture.par_pixels_mut().for_each(|pixel| {
            let part = 255.0 / f32::from(pixel.0[3]).max(1.0);
            pixel.0[..3].iter_mut().for_each(|v| *v = (f32::from(*v) * part + 0.5).min(255.0) as u8);
        });
    }
    picture
}

impl Opened {
    /// Makes the background see-through, if it was clicked.
    fn edit(&mut self, edits: &Edits) {
        let (w, h) = self.pixels.dimensions();
        if let Some(gone) = edit::erased(w as usize, h as usize, &edits.erased) {
            let pixels = self.pixels.as_flat_samples_mut().samples;
            pixels.par_chunks_mut(4).zip(&gone).filter(|(_, gone)| **gone).for_each(|(pixel, _)| pixel.fill(0));
            if let Some(opacity) = &mut self.opacity {
                opacity.par_iter_mut().zip(&gone).filter(|(_, gone)| **gone).for_each(|(opacity, _)| *opacity = 0);
            } else if self.inks {
                let opacity = gone.iter().map(|&gone| if gone { 0 } else { 255 }).collect();
                self.opacity = GrayImage::from_raw(w, h, opacity);
            }
        }
        if edits.cut.points.is_empty() {
            return;
        }
        let mut colours = self.pixels.as_raw().as_chunks::<4>().0.to_vec();
        let mut opacity: Vec<u8> = match self.inks {
            // What was deleted stays deleted.
            true => self.opacity.as_ref().map_or_else(|| vec![255; colours.len()], |opacity| opacity.as_raw().clone()),
            false => colours.par_iter_mut().map(|colour| std::mem::take(&mut colour[3])).collect(),
        };
        let inks = self.inks;
        let seen = |colour: [u8; 4]| match inks {
            true => screen(colour),
            false => std::array::from_fn(|i| f32::from(colour[i])),
        };
        edit::cut(w as usize, &mut colours, &mut opacity, seen, &edits.cut, 1.0);
        if inks {
            self.opacity = GrayImage::from_raw(w, h, opacity);
        } else {
            colours.par_iter_mut().zip(opacity).for_each(|(colour, opacity)| {
                *colour = if opacity > 0 { [colour[0], colour[1], colour[2], opacity] } else { [0; 4] };
            });
        }
        self.pixels = RgbaImage::from_raw(w, h, colours.into_flattened()).expect("there are as many pixels as before");
    }

    /// The image as it looks on screen.
    pub fn to_screen(mut self) -> RgbaImage {
        if self.inks {
            self.pixels.par_pixels_mut().for_each(|pixel| {
                let [r, g, b] = screen(pixel.0).map(|v| (v + 0.5) as u8);
                pixel.0 = [r, g, b, 255];
            });
            if let Some(opacity) = &self.opacity {
                self.pixels.pixels_mut().zip(opacity.as_raw()).for_each(|(pixel, opacity)| pixel.0[3] = *opacity);
            }
        }
        self.pixels
    }

    /// The image as inks, at the size it is on paper. Or with its own red, green and
    /// blue, if it has those.
    pub fn to_sheet(self, keep_rgb: bool) -> Sheet {
        let rgb = keep_rgb && !self.inks;
        let times = DPI / self.dpi;
        let (w, h) = self.pixels.dimensions();
        let new = |size: u32| ((f64::from(size) * times).round() as u32).max(1);
        // Being a few pixels off isn't worth changing every pixel for.
        let to = if (times - 1.0).abs() < 0.003 { (w, h) } else { (new(w), new(h)) };
        let filled = self.inks && self.opacity.is_none();
        let opacity = self.opacity.map(|opacity| match opacity.dimensions() == to {
            true => opacity,
            false => imageops::resize(&opacity, to.0, to.1, FilterType::Triangle),
        });
        let picture = resize(self.pixels, to, self.inks);
        let (w, h) = (to.0 as usize, to.1 as usize);

        // Artwork that comes close to the edge gets room for its bleed.
        let room = (ROOM / 25.4 * DPI).ceil() as usize + 1;
        let close = filled
            || picture.enumerate_pixels().any(|(x, y, pixel)| {
                let there = opacity.as_ref().map_or(pixel.0[3], |opacity| opacity.get_pixel(x, y).0[0]);
                let (x, y) = (x as usize, y as usize);
                there > 0 && (x < room || y < room || x + room >= w || y + room >= h)
            });
        Self { pixels: picture, opacity, ..self }.fill(rgb, if close { room } else { 0 })
    }

    /// Every pixel as it is, with nothing around them.
    pub fn to_plain_sheet(self, keep_rgb: bool) -> Sheet {
        let rgb = keep_rgb && !self.inks;
        self.fill(rgb, 0)
    }

    /// Puts the image on a sheet with this much room around it.
    fn fill(self, rgb: bool, room: usize) -> Sheet {
        let (w, h) = (self.pixels.width() as usize, self.pixels.height() as usize);
        let mut sheet = Sheet::new(w + 2 * room, h + 2 * room);
        (sheet.rgb, sheet.profile) = (rgb, self.profile.filter(|_| rgb));
        let wide = sheet.width;
        let (pixels, _) = self.pixels.as_raw().as_chunks::<4>();
        let rows = sheet.pixels.par_chunks_mut(wide).skip(room).zip(pixels.par_chunks(w));
        rows.for_each(|(row, pixels)| {
            // Neighbours are often the same.
            let mut last = ([0; 3], ink_from_rgb([0.0; 3]));
            for (out, &pixel) in row[room..].iter_mut().zip(pixels) {
                let [r, g, b, opacity] = pixel;
                if self.inks {
                    *out = [r, g, b, opacity, 255];
                } else if rgb && opacity > 0 {
                    *out = [255 - r, 255 - g, 255 - b, 0, opacity];
                } else if opacity > 0 {
                    if last.0 != [r, g, b] {
                        last = ([r, g, b], ink_from_rgb([r, g, b].map(|v| f32::from(v) / 255.0)));
                    }
                    let [c, m, y, k] = last.1;
                    *out = [c, m, y, k, opacity];
                }
            }
        });
        if let Some(opacity) = &self.opacity {
            let rows = sheet.pixels.par_chunks_mut(wide).skip(room).zip(opacity.as_raw().par_chunks(w));
            rows.for_each(|(row, opacity)| {
                row[room..].iter_mut().zip(opacity).for_each(|(out, &opacity)| if opacity > 0 { out[4] = opacity } else { *out = [0; 5] });
            });
        }
        sheet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_resolution_is_found() {
        let png = |each: u32, unit: u8| {
            [b"\x89PNG\r\n\x1a\n....pHYs".as_slice(), &each.to_be_bytes(), &each.to_be_bytes(), &[unit]].concat()
        };
        assert_eq!(real_dpi(dpi(&png(23622, 1))).round(), 600.0);
        assert_eq!(real_dpi(dpi(&png(2835, 1))), DPI);
        assert_eq!(real_dpi(dpi(&png(23622, 0))), DPI);
        let jpeg = |unit: u8| [b"\xFF\xD8\xFF\xE0\0\x10JFIF\0\x01\x02".as_slice(), &[unit, 0, 200, 0, 200]].concat();
        assert_eq!(dpi(&jpeg(1)), Some(200.0));
        assert_eq!(dpi(&jpeg(2)), Some(508.0));
        assert_eq!(dpi(b"BM"), None);
    }

    #[test]
    fn print_inks_stay_the_same() {
        use jpeg_encoder::{ColorType, Encoder};
        let inks = [10, 200, 90, 30];
        let file = std::env::temp_dir().join(format!("bleed maker inks {}.jpg", std::process::id()));
        for kind in [ColorType::Cmyk, ColorType::CmykAsYcck] {
            let mut bytes = Vec::new();
            Encoder::new(&mut bytes, 100).encode(&inks.repeat(64 * 64), 64, 64, kind).unwrap();
            assert!(from_adobe(&bytes));
            std::fs::write(&file, &bytes).unwrap();
            let image = open(&file).unwrap();
            assert!(image.inks);
            let found = image.pixels.get_pixel(30, 30).0;
            assert!(found.iter().zip(inks).all(|(a, b)| a.abs_diff(b) <= 2), "{kind:?}: {found:?}");
        }
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn an_image_becomes_a_sheet() {
        // See-through around a red middle, then red up to the edge.
        let picture = |border: u32| {
            RgbaImage::from_fn(400, 300, |x, y| {
                let inside = x >= border && y >= border && x < 400 - border && y < 300 - border;
                image::Rgba(if inside { [200, 0, 0, 255] } else { [9, 9, 9, 0] })
            })
        };
        let image = |pixels, inks, dpi| Opened { pixels, inks, opacity: None, dpi, profile: Some(vec![1]) };
        let sheet = image(picture(80), false, DPI).to_sheet(false);
        assert!(!sheet.rgb && sheet.profile.is_none());
        assert_eq!((sheet.width, sheet.height), (400, 300));
        assert_eq!(sheet.pixels[0], [0; 5]);
        let red = sheet.pixels[150 * 400 + 200];
        assert!(red[0] < 80 && red[1] > 220 && red[2] > 200 && red[4] == 255, "{red:?}");

        // With its own colours.
        let own = image(picture(80), false, DPI).to_sheet(true);
        assert!(own.rgb && own.profile.is_some());
        assert_eq!((own.pixels[0], own.pixels[150 * 400 + 200]), ([0; 5], [55, 255, 255, 0, 255]));
        assert_eq!(own.visible(150 * 400 + 200), [200, 0, 0, 255]);

        let sheet = image(picture(0), false, 600.0).to_sheet(false);
        let room = (sheet.width - 200) / 2;
        assert!(room >= 60 && sheet.height == 150 + 2 * room);
        let row = &sheet.pixels[sheet.height / 2 * sheet.width..][..sheet.width];
        assert_eq!((row[room - 1][4], row[room], row[sheet.width - room][4]), (0, red, 0));

        // Inks stay exactly as they are.
        let inks = RgbaImage::from_pixel(50, 50, image::Rgba([1, 2, 3, 4]));
        let sheet = image(inks, true, DPI).to_sheet(true);
        assert!(!sheet.rgb && sheet.profile.is_none());
        assert_eq!(sheet.pixels[sheet.pixels.len() / 2 + sheet.width / 2], [1, 2, 3, 4, 255]);
    }
}
