//! Pictures placed in the PDF.

use std::io::Read;

use lopdf::{Document, Object, Stream};
use rayon::prelude::*;

use crate::read::{Result, Weights, get, number, numbers, resolve, unsupported};

pub struct Picture {
    pub width: usize,
    pub height: usize,
    inks: Vec<[u8; 4]>,
    /// Missing when the picture is fully solid.
    opacity: Option<Vec<u8>>,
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

pub fn load_picture(doc: &Document, stream: &Stream) -> Result<Picture> {
    let dict = &stream.dict;
    if get(doc, dict, b"ImageMask").is_some_and(|m| m.as_bool().is_ok_and(|on| on)) {
        return Err(unsupported("a one-colour stencil picture"));
    }
    if get(doc, dict, b"Mask").is_some() {
        return Err(unsupported("a picture with a hard mask"));
    }
    let raw = load_channels(doc, stream)?;
    let inks: Vec<[u8; 4]> = match raw.channels {
        4 => raw.data.as_chunks().0.to_vec(),
        1 => raw.data.iter().map(|&v| [0, 0, 0, 255 - v]).collect(),
        _ => return Err(unsupported("a picture that isn't CMYK")),
    };
    let mut picture = Picture { width: raw.width, height: raw.height, inks, opacity: None };

    if let Some(mask) = get(doc, dict, b"SMask").and_then(|m| m.as_stream().ok()) {
        let opacity = load_channels(doc, mask)?;
        if (opacity.width, opacity.height, opacity.channels) != (picture.width, picture.height, 1) {
            return Err(unsupported("a picture mask of a different size than the picture"));
        }
        // Photoshop saves the colours already mixed with a background colour.
        if let Some(matte) = get(doc, &mask.dict, b"Matte").map(|m| numbers(doc, m)) {
            let matte: [f32; 4] =
                std::array::from_fn(|i| matte.get(i).copied().unwrap_or(0.0) as f32 * 255.0);
            picture.inks.par_iter_mut().zip(&opacity.data).for_each(|(ink, &opacity)| {
                if opacity != 0 && opacity != 255 {
                    for (v, m) in ink.iter_mut().zip(matte) {
                        let real = m + (f32::from(*v) - m) * 255.0 / f32::from(opacity);
                        *v = (real + 0.5).clamp(0.0, 255.0) as u8;
                    }
                }
            });
        }
        picture.opacity = Some(opacity.data);
    }
    Ok(picture)
}

struct Raw {
    width: usize,
    height: usize,
    channels: usize,
    data: Vec<u8>,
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
    let is_icc = |list: &[Object]| {
        list.first().is_some_and(|n| n.as_name().is_ok_and(|n| n == b"ICCBased"))
    };
    let channels = match get(doc, dict, b"ColorSpace") {
        Some(Object::Name(n)) if n == b"DeviceCMYK" => 4,
        Some(Object::Name(n)) if n == b"DeviceGray" => 1,
        Some(Object::Array(list)) if is_icc(list) => list
            .get(1)
            .and_then(|s| resolve(doc, s).as_stream().ok())
            .and_then(|s| get(doc, &s.dict, b"N").and_then(number))
            .unwrap_or(0.0) as usize,
        _ => 0,
    };
    if channels != 1 && channels != 4 {
        return Err(unsupported("a picture that isn't CMYK"));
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
    Ok(Raw { width, height, channels, data })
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
