//! Saves the sheet as a PDF laid out like the ones Photoshop makes: one CMYK
//! picture with a transparency mask. The picture is stored without any loss.

use std::{fs::File, io::Write, path::Path};

use flate2::{Compress, Compression, FlushCompress, Status};
use rayon::prelude::*;

use crate::{
    sheet::{DPI, Sheet},
    trace::{Point, Segment, Shape},
    vector::Drawing,
};

/// Marks the files made by this app.
pub const SIGNATURE: &str = "(Bleed Maker)";

pub fn save_pdf(sheet: &Sheet, to: &Path) -> std::io::Result<()> {
    let (w, h) = (sheet.width, sheet.height);
    let (wide, high) = (points(w), points(h));
    let page = format!("q\n{wide:.6} 0 0 {high:.6} 0 0 cm\n/Im0 Do\nQ\n");
    let [inks, opacity] = pictures(sheet, 6);
    let spaces = match sheet.profile {
        Some(_) => " /ColorSpace << /DefaultCMYK [/ICCBased 8 0 R] >>",
        None => "",
    };
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {wide:.6} {high:.6}] /Contents 4 0 R \
             /Resources << /XObject << /Im0 5 0 R >>{spaces} >> >>"
        )
        .into_bytes(),
        stream("", page.as_bytes()),
        inks,
        opacity,
        format!("<< /Producer {SIGNATURE} >>").into_bytes(),
    ];
    if let Some(profile) = &sheet.profile {
        objects.push(stream("/N 4", profile));
    }

    save_objects(&objects, to)
}

fn points(pixels: usize) -> f64 {
    pixels as f64 * 72.0 / DPI
}

fn stream(head: &str, data: &[u8]) -> Vec<u8> {
    let head = format!("<< {head} /Length {} >>\nstream\n", data.len());
    [head.as_bytes(), data, b"\nendstream"].concat()
}

fn zipped(page: &str) -> std::io::Result<Vec<u8>> {
    let mut zip = flate2::write::ZlibEncoder::new(Vec::new(), Compression::best());
    zip.write_all(page.as_bytes())?;
    Ok(stream("/Filter /FlateDecode", &zip.finish()?))
}

/// The inks of a sheet and its opacity, which is object number `opacity_at`.
fn pictures(sheet: &Sheet, opacity_at: usize) -> [Vec<u8>; 2] {
    let (w, h) = (sheet.width, sheet.height);
    let picture = |space: &str, channels: usize, extra: &str, data: &[u8]| {
        let head = format!(
            "/Type /XObject /Subtype /Image /Width {w} /Height {h} /BitsPerComponent 8 \
             /ColorSpace /{space} /Filter /FlateDecode /DecodeParms << /Predictor 2 \
             /Colors {channels} /BitsPerComponent 8 /Columns {w} >>{extra}"
        );
        stream(&head, data)
    };
    let (inks, opacity) = rayon::join(
        || compress(sheet, 4, |pixel, out| out.copy_from_slice(&pixel[..4])),
        || compress(sheet, 1, |pixel, out| out[0] = pixel[4]),
    );
    [
        picture("DeviceCMYK", 4, &format!(" /SMask {opacity_at} 0 R"), &inks),
        picture("DeviceGray", 1, "", &opacity),
    ]
}

/// The artwork of a file: pixels, or shapes that each have one colour.
#[derive(Clone, Copy)]
pub enum Art<'a> {
    Picture(&'a Sheet),
    Vector(&'a Drawing),
}

/// Saves the artwork on its own.
pub fn save_art(art: Art, to: &Path) -> std::io::Result<()> {
    match art {
        Art::Picture(sheet) => save_pdf(sheet, to),
        Art::Vector(_) => save_layers(art, None, to),
    }
}

/// Saves the artwork and its mask on one page, as two layers. The mask lies
/// underneath so that the page looks like the artwork. The artwork is set to
/// overprint, which keeps the mask whole on the plate of its own spot colour.
pub fn save_together(art: Art, mask: &[Shape], to: &Path) -> std::io::Result<()> {
    save_layers(art, Some(mask), to)
}

fn save_layers(art: Art, mask: Option<&[Shape]>, to: &Path) -> std::io::Result<()> {
    let (w, h) = match art {
        Art::Picture(sheet) => (sheet.width, sheet.height),
        Art::Vector(drawing) => (drawing.width, drawing.height),
    };
    let (wide, high) = (points(w), points(h));
    let (mut page, mut spaces, mut extra) = (String::new(), String::new(), String::new());
    // The first seven have a fixed number, and are filled in at the end.
    let mut objects: Vec<Vec<u8>> = vec![Vec::new(); 7];
    let mut root = String::new();
    let mut add = |object: Vec<u8>| {
        objects.push(object);
        objects.len()
    };
    if let Some(mask) = mask {
        let [below, above] = ["Mask", "Artwork"].map(|name| add(format!("<< /Type /OCG /Name ({name}) >>").into_bytes()));
        root = format!(" /Version /1.5 /OCProperties << /OCGs [{below} 0 R {above} 0 R] /D << /Order [{above} 0 R {below} 0 R] /ON [{below} 0 R {above} 0 R] >> >>");
        let tint = add(spot_tint().into_bytes());
        let apart = add(b"<< /Type /ExtGState /OP false /op false /OPM 0 >>".to_vec());
        let over = add(b"<< /Type /ExtGState /OP true /op true /OPM 0 >>".to_vec());
        spaces += &format!(" /{SPOT} [/Separation /{SPOT} /DeviceCMYK {tint} 0 R]");
        extra = format!(
            " /ExtGState << /op0 {apart} 0 R /op1 {over} 0 R >> /Properties << /MC0 {below} 0 R /MC1 {above} 0 R >>"
        );
        page += &format!("/OC /MC0 BDC\nq\n/op0 gs\n/{SPOT} cs 1.000000 scn\n{}f*\nQ\nEMC\n", path(mask, high));
        page += "/OC /MC1 BDC\nq\n/op1 gs\n";
    }
    match art {
        Art::Picture(sheet) => {
            page += &format!("q\n{wide:.6} 0 0 {high:.6} 0 0 cm\n/Im0 Do\nQ\n");
            // The opacity gets its number first, as the inks refer to it.
            let opacity_at = add(Vec::new());
            let [inks, opacity] = pictures(sheet, opacity_at);
            let inks = add(inks);
            extra += &format!(" /XObject << /Im0 {inks} 0 R >>");
            if let Some(profile) = &sheet.profile {
                let profile = add(stream("/N 4", profile));
                spaces += &format!(" /DefaultCMYK [/ICCBased {profile} 0 R]");
            }
            objects[opacity_at - 1] = opacity;
        }
        Art::Vector(drawing) => {
            for layer in &drawing.layers {
                let ink = layer.ink.map(|v| format!("{:.4}", f64::from(v) / 255.0)).join(" ");
                page += &format!("{ink} k\n{}f*\n", path(&layer.shapes, high));
            }
        }
    }
    if mask.is_some() {
        page += "Q\nEMC\n";
    }
    let fixed = [
        format!("<< /Type /Catalog /Pages 2 0 R{root} >>"),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".into(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {wide:.6} {high:.6}] /Resources 5 0 R /Contents 4 0 R >>"),
        String::new(),
        format!("<< /ColorSpace <<{spaces} >>{extra} >>"),
        "null".into(),
        format!("<< /Producer {SIGNATURE} >>"),
    ];
    for (object, fixed) in objects.iter_mut().zip(fixed) {
        *object = fixed.into_bytes();
    }
    objects[3] = zipped(&page)?;
    save_objects(&objects, to)
}

/// The way the pen goes around shapes on a page of this height.
fn path(shapes: &[Shape], high: f64) -> String {
    let place = |[x, y]: Point| format!("{:.4} {:.4}", x * 72.0 / DPI, high - y * 72.0 / DPI);
    let mut page = String::new();
    for shape in shapes {
        page += &format!("{} m\n", place(shape.start));
        for segment in &shape.segments {
            page += &match *segment {
                Segment::Line(to) => format!("{} l\n", place(to)),
                Segment::Curve(a, b, to) => format!("{} {} {} c\n", place(a), place(b), place(to)),
            };
        }
        page += "h\n";
    }
    page
}

/// Puts the parts of a PDF together and saves it. The first part is the root
/// and the seventh says who made it.
fn save_objects(objects: &[Vec<u8>], to: &Path) -> std::io::Result<()> {
    let mut pdf = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n", i + 1).bytes());
        pdf.extend(object);
        pdf.extend(b"\nendobj\n");
    }
    let (xref, count) = (pdf.len(), objects.len() + 1);
    pdf.extend(format!("xref\n0 {count}\n0000000000 65535 f \n").bytes());
    for offset in offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    let end = format!("trailer\n<< /Size {count} /Root 1 0 R /Info 7 0 R >>\n% {SIGNATURE}\nstartxref\n{xref}\n%%EOF\n");
    pdf.extend(end.bytes());

    // Never leave half a file under the real name.
    let mut temp = to.as_os_str().to_owned();
    temp.push(".saving");
    let save = || {
        let mut file = File::create(&temp)?;
        file.write_all(&pdf)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, to)
    };
    let result = save();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// The spot colour the print machine looks for, and how it looks on screen.
const SPOT: &str = "IHT#20BLACK";
const SPOT_CMYK: &str = "0.301961 0.301961 0.301961 1.000000";

fn spot_tint() -> String {
    format!("<< /FunctionType 2 /Domain [0 1] /Range [0 1 0 1 0 1 0 1] /C0 [0 0 0 0] /C1 [{SPOT_CMYK}] /N 1 >>")
}

/// Saves the mask the way the print machine wants it: only a path, filled with
/// the spot colour.
pub fn save_mask(shapes: &[Shape], width: usize, height: usize, to: &Path) -> std::io::Result<()> {
    let (wide, high) = (points(width), points(height));
    let page = path(shapes, high);
    let page = zipped(&format!("/Layer /MC0 BDC\n/op0 gs\n/{SPOT} cs 1.000000 scn\n{page}f*\nEMC\n"))?;
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".into(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {wide:.6} {high:.6}] \
             /Resources 4 0 R /Contents 5 0 R >>"
        ),
        format!(
            "<< /ColorSpace << /{SPOT} 6 0 R >> /ExtGState << /op0 9 0 R >> \
             /Properties << /MC0 10 0 R >> >>"
        ),
        String::new(),
        format!("[/Separation /{SPOT} /DeviceCMYK 8 0 R]"),
        format!("<< /Producer {SIGNATURE} >>"),
        spot_tint(),
        "<< /Type /ExtGState /OP false /op false /OPM 0 >>".into(),
        "<< /Title (Layer 1) /Visible true /Printed true /Preview true /Editable true \
         /Dimmed false /Color [0 0 0] >>"
            .into(),
    ];
    let mut objects = objects.map(String::into_bytes);
    objects[4] = page;
    save_objects(&objects, to)
}

/// Zlib data, made in pieces on all processor cores.
fn compress(sheet: &Sheet, channels: usize, pick: impl Fn(&[u8; 5], &mut [u8]) + Sync) -> Vec<u8> {
    const ROWS: usize = 64;
    let row_bytes = sheet.width * channels;
    let pieces = sheet.height.div_ceil(ROWS);
    let done: Vec<(Vec<u8>, u32, usize)> = sheet
        .pixels
        .par_chunks(ROWS * sheet.width)
        .enumerate()
        .map(|(i, pixels)| {
            let mut raw = vec![0; pixels.len() * channels];
            for (pixel, out) in pixels.iter().zip(raw.chunks_exact_mut(channels)) {
                pick(pixel, out);
            }
            // Store differences to the pixel on the left, which pack better.
            for row in raw.chunks_exact_mut(row_bytes) {
                for x in (channels..row_bytes).rev() {
                    row[x] = row[x].wrapping_sub(row[x - channels]);
                }
            }
            let check = simd_adler32::adler32(&&raw[..]);
            (deflate(&raw, i + 1 == pieces), check, raw.len())
        })
        .collect();

    let mut out = vec![0x78, 0x9C];
    let mut check = 1;
    for (piece, part, length) in done {
        out.extend(piece);
        check = join_checks(check, part, length);
    }
    out.extend(check.to_be_bytes());
    out
}

fn deflate(raw: &[u8], last: bool) -> Vec<u8> {
    let mut packer = Compress::new(Compression::new(5), false);
    let mut out = Vec::with_capacity(raw.len() / 2 + 1024);
    let finish = if last { FlushCompress::Finish } else { FlushCompress::Sync };
    loop {
        let at = packer.total_in() as usize;
        let status = packer.compress_vec(&raw[at..], &mut out, finish).expect("the settings are valid");
        let all_read = packer.total_in() as usize == raw.len();
        // Spare room left over means everything has been written out.
        if status == Status::StreamEnd || (!last && all_read && out.len() < out.capacity()) {
            return out;
        }
        out.reserve(raw.len() / 4 + 1024);
    }
}

/// The checksum of two pieces put together, from the checksum of each.
fn join_checks(a: u32, b: u32, b_length: usize) -> u32 {
    const BASE: u64 = 65521;
    let (a1, a2) = (u64::from(a & 0xFFFF), u64::from(a >> 16));
    let (b1, b2) = (u64::from(b & 0xFFFF), u64::from(b >> 16));
    let length = b_length as u64 % BASE;
    let low = (a1 + b1 + BASE - 1) % BASE;
    let high = (a2 + b2 + length * (a1 + BASE - 1)) % BASE;
    ((high << 16) | low) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::read_sheet;

    #[test]
    fn a_saved_sheet_reads_back_exactly() {
        let mut sheet = Sheet::new(301, 200);
        for (i, p) in sheet.pixels.iter_mut().enumerate() {
            let v = (i * 7919 % 251) as u8;
            *p = if i % 3 == 0 { [0; 5] } else { [v, 255 - v, v / 2, 9, 255] };
        }
        sheet.profile = Some(vec![1, 2, 3]);
        let file = std::env::temp_dir().join(format!("bleed-maker-{}.pdf", std::process::id()));
        save_pdf(&sheet, &file).unwrap();
        let back = read_sheet(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!((back.width, back.height, &back.profile), (301, 200, &sheet.profile));
        assert!(back.pixels == sheet.pixels);
    }
}
