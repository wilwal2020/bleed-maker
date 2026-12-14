//! Pictures placed in the PDF.

use std::io::Read;

use lopdf::{Document, Object, Stream};
use rayon::prelude::*;

use crate::{
    read::{HAS_INKS, Result, Weights, get, number, numbers, resolve, unsupported},
    vector::ink_from_rgb,
};

pub struct Picture {
    pub width: usize,
    pub height: usize,
    inks: Vec<[u8; 4]>,
    /// Missing when the picture is fully solid.
    opacity: Option<Vec<u8>>,
    /// Whether it came with red, green and blue, and the profile for those.
    pub was_rgb: bool,
    pub profile: Option<Vec<u8>>,
}

impl Picture {
    /// The colour and opacity of one sheet pixel. See-through picture pixels
    /// don't count towards the colour, so nothing from outside the cut-out
    /// mixes in.
    pub fn sample(&self, across: &Weights, down: &Weights) -> Option<([f32; 4], f32)> {
        let (mut sum, mut total) = ([0.0_f32; 4], 0.0_f32);
        for (j, &wy) in down.amounts.iter().enumerate() {
            let at = (down.first + j) * self.width + across.first;
            for (i, &wx) in across.amounts.iter().enumerate() {
                let opacity = self.opacity.as_ref().map_or(255, |o| o[at + i]);
                if opacity == 0 {
                    continue;
                }
                let weight = wx * wy * f32::from(opacity) / 255.0;
                total += weight;
                for (s, &ink) in sum.iter_mut().zip(&self.inks[at + i]) {
                    *s += weight * f32::from(ink);
                }
            }
        }
        (total > 0.002).then(|| (sum.map(|s| (s / total).clamp(0.0, 255.0)), total.min(1.0)))
    }
}

/// With inks, or for an RGB sheet. The inks of a picture don't fit on one of those.
pub fn load_picture(doc: &Document, stream: &Stream, rgb: bool) -> Result<Picture> {
    let dict = &stream.dict;
    if get(doc, dict, b"ImageMask").is_some_and(|m| m.as_bool().is_ok_and(|on| on)) {
        return Err(unsupported("a one-colour stencil picture"));
    }
    if get(doc, dict, b"Mask").is_some() {
        return Err(unsupported("a picture with a hard mask"));
    }
    let mut raw = load_channels(doc, stream)?;
    if rgb && raw.channels == 4 {
        return Err(HAS_INKS.into());
    }
    let mut opacity = None;
    if let Some(mask) = get(doc, dict, b"SMask").and_then(|m| m.as_stream().ok()) {
        let own = load_channels(doc, mask)?;
        if (own.width, own.height, own.channels) != (raw.width, raw.height, 1) {
            return Err(unsupported("a picture mask of a different size than the picture"));
        }
        // Photoshop saves the colours already mixed with a background colour.
        if let Some(matte) = get(doc, &mask.dict, b"Matte").map(|m| numbers(doc, m)) {
            let matte: [f32; 4] =
                std::array::from_fn(|i| matte.get(i).copied().unwrap_or(0.0) as f32 * 255.0);
            raw.data.par_chunks_mut(raw.channels).zip(&own.data).for_each(|(colour, &opacity)| {
                if opacity != 0 && opacity != 255 {
                    for (v, m) in colour.iter_mut().zip(matte) {
                        let real = m + (f32::from(*v) - m) * 255.0 / f32::from(opacity);
                        *v = (real + 0.5).clamp(0.0, 255.0) as u8;
                    }
                }
            });
        }
        opacity = Some(own.data);
    }
    let mut inks = vec![[0; 4]; raw.width * raw.height];
    let wide = raw.width.max(1);
    inks.par_chunks_mut(wide).zip(raw.data.par_chunks(wide * raw.channels)).for_each(|(inks, row)| {
        // Neighbours are often the same.
        let mut last = ([0; 3], ink_from_rgb([0.0; 3]));
        for (ink, colour) in inks.iter_mut().zip(row.chunks_exact(raw.channels)) {
            *ink = match *colour {
                [c, m, y, k] => [c, m, y, k],
                [grey] => grey_ink(grey, rgb),
                [r, g, b] if rgb => [255 - r, 255 - g, 255 - b, 0],
                [r, g, b] => {
                    if last.0 != [r, g, b] {
                        last = ([r, g, b], ink_from_rgb([r, g, b].map(|v| f32::from(v) / 255.0)));
                    }
                    last.1
                }
                _ => unreachable!("other numbers of channels are refused"),
            };
        }
    });
    let (width, height, was_rgb) = (raw.width, raw.height, raw.channels == 3);
    Ok(Picture { width, height, inks, opacity, was_rgb, profile: raw.profile })
}

/// Grey as black ink, or for an RGB sheet.
pub fn grey_ink(v: u8, rgb: bool) -> [u8; 4] {
    if rgb { [255 - v, 255 - v, 255 - v, 0] } else { [0, 0, 0, 255 - v] }
}

struct Raw {
    width: usize,
    height: usize,
    channels: usize,
    data: Vec<u8>,
    /// Only for red, green and blue.
    profile: Option<Vec<u8>>,
}

fn load_channels(doc: &Document, stream: &Stream) -> Result<Raw> {
    let dict = &stream.dict;
    let damaged = |why: &str| format!("Can't read a picture in this PDF ({why})");
    let int = |key: &[u8]| get(doc, dict, key).and_then(number).map(|n| n as usize);
    let (Some(width), Some(height)) = (int(b"Width"), int(b"Height")) else {
        return Err(damaged("no size"));
    };
    if int(b"BitsPerComponent") != Some(8) {
        return Err(unsupported("a picture that isn't 8 bits per colour"));
    }
    let is = |list: &[Object], what: &[u8]| list.first().is_some_and(|n| n.as_name().is_ok_and(|n| n == what));
    let mut profile = None;
    let channels = match get(doc, dict, b"ColorSpace") {
        Some(Object::Name(n)) if n == b"DeviceCMYK" => 4,
        Some(Object::Name(n)) if n == b"DeviceGray" => 1,
        Some(Object::Name(n)) if n == b"DeviceRGB" => 3,
        Some(Object::Array(list)) if is(list, b"CalRGB") => 3,
        Some(Object::Array(list)) if is(list, b"ICCBased") => {
            let icc = list.get(1).and_then(|s| resolve(doc, s).as_stream().ok());
            let channels = icc.and_then(|s| get(doc, &s.dict, b"N").and_then(number)).unwrap_or(0.0) as usize;
            profile = icc.filter(|_| channels == 3).and_then(|s| s.get_plain_content().ok());
            channels
        }
        _ => 0,
    };
    if ![1, 3, 4].contains(&channels) {
        return Err(unsupported("a picture that isn't CMYK or RGB"));
    }

    let filters = stream.filters().unwrap_or_default();
    let size = width * height * channels;
    let mut data = match filters[..] {
        [] => stream.content.clone(),
        [b"FlateDecode"] => {
            let parms = get(doc, dict, b"DecodeParms").map(|p| match p {
                Object::Array(list) => list.first().map_or(p, |o| resolve(doc, o)),
                p => p,
            });
            let predictor = parms
                .and_then(|p| p.as_dict().ok())
                .and_then(|p| get(doc, p, b"Predictor").and_then(number))
                .unwrap_or(1.0) as u8;
            let mut data = Vec::with_capacity(size + height);
            flate2::read::ZlibDecoder::new(&stream.content[..])
                .read_to_end(&mut data)
                .map_err(|e| damaged(&e.to_string()))?;
            undo_predictor(data, predictor, width * channels, channels)
        }
        [b"DCTDecode"] => {
            let mut decoder = jpeg_decoder::Decoder::new(&stream.content[..]);
            let mut data = decoder.decode().map_err(|e| damaged(&e.to_string()))?;
            let info = decoder.info().ok_or_else(|| damaged("empty JPEG"))?;
            if (usize::from(info.width), usize::from(info.height)) != (width, height) {
                return Err(damaged("the JPEG has the wrong size"));
            }
            if channels == 4 {
                // The decoder hands back CMYK the other way round.
                data.par_iter_mut().for_each(|v| *v = 255 - *v);
            }
            data
        }
        _ => return Err(unsupported("an unusual picture format")),
    };
    if data.len() < size {
        return Err(damaged("it is cut short"));
    }
    data.truncate(size);
    if let Some(decode) = get(doc, dict, b"Decode").map(|d| numbers(doc, d)) {
        if decode.chunks(2).all(|d| *d == [1.0, 0.0]) {
            data.par_iter_mut().for_each(|v| *v = 255 - *v);
        } else if !decode.chunks(2).all(|d| *d == [0.0, 1.0]) {
            return Err(unsupported("a picture with adjusted levels"));
        }
    }
    Ok(Raw { width, height, channels, data, profile })
}

/// Compressed pictures often store differences between pixels instead of values.
fn undo_predictor(mut data: Vec<u8>, predictor: u8, row: usize, pixel: usize) -> Vec<u8> {
    match predictor {
        2 => {
            data.par_chunks_mut(row).for_each(|row| {
                for i in pixel..row.len() {
                    row[i] = row[i].wrapping_add(row[i - pixel]);
                }
            });
            data
        }
        10..=15 => {
            let mut out: Vec<u8> = Vec::with_capacity(data.len());
            let mut above = vec![0_u8; row];
            for line in data.chunks_exact(row + 1) {
                let (kind, mut now) = (line[0], line[1..].to_vec());
                for i in 0..row {
                    let left = if i >= pixel { now[i - pixel] } else { 0 };
                    let corner = if i >= pixel { above[i - pixel] } else { 0 };
                    let guess = match kind {
                        1 => left,
                        2 => above[i],
                        3 => ((u16::from(left) + u16::from(above[i])) / 2) as u8,
                        4 => paeth(left, above[i], corner),
                        _ => 0,
                    };
                    now[i] = now[i].wrapping_add(guess);
                }
                out.extend_from_slice(&now);
                above = now;
            }
            out
        }
        _ => data,
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (x, y, z) = (i16::from(a), i16::from(b), i16::from(c));
    let (pa, pb, pc) = ((y - z).abs(), (x - z).abs(), (x + y - 2 * z).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}
