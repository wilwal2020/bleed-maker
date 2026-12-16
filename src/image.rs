//! Pictures placed in the PDF.

use std::{io::Read, ops::Range};

use lopdf::{Document, Object, Stream};
use rayon::prelude::*;

use crate::{
    func::Bits,
    read::{HAS_INKS, Result, Weights, get, number, numbers, resolve, unsupported},
    space::{Base, ColourSpace},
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

    /// Mixes some of the rows to one, between these columns, once for each of `downs`. Adds the
    /// inks times the opacity, and that.
    pub fn rows(&self, downs: &[Weights], columns: Range<usize>, sums: &mut [([f32; 4], f32)]) {
        for (down, line) in downs.iter().zip(sums.chunks_mut(columns.len().max(1))) {
            for (j, weight) in down.amounts.iter().enumerate() {
                let row = (down.first + j) * self.width;
                let row = row + columns.start..row + columns.end;
                let inks = &self.inks[row.clone()];
                match &self.opacity {
                    Some(opacity) => {
                        for ((sum, ink), &opacity) in line.iter_mut().zip(inks).zip(&opacity[row]) {
                            if opacity > 0 {
                                add(sum, ink, weight / 255.0 * f32::from(opacity));
                            }
                        }
                    }
                    None => line.iter_mut().zip(inks).for_each(|(sum, ink)| add(sum, ink, *weight)),
                }
            }
        }
    }

    /// The same with some of the columns, between these rows.
    pub fn columns(&self, acrosses: &[Weights], rows: Range<usize>, sums: &mut [([f32; 4], f32)]) {
        let count = rows.len();
        for (to, row) in rows.enumerate() {
            for (line, across) in acrosses.iter().enumerate() {
                let sum = &mut sums[line * count + to];
                let from = row * self.width + across.first;
                for ((at, ink), weight) in (from..).zip(&self.inks[from..]).zip(&across.amounts) {
                    let opacity = self.opacity.as_ref().map_or(255, |opacity| opacity[at]);
                    if opacity > 0 {
                        add(sum, ink, weight / 255.0 * f32::from(opacity));
                    }
                }
            }
        }
    }
}

fn add((sum, opacity): &mut ([f32; 4], f32), ink: &[u8; 4], weight: f32) {
    (0..4).for_each(|i| sum[i] += weight * f32::from(ink[i]));
    *opacity += weight;
}

/// With inks, or for an RGB sheet. The inks of a picture don't fit on one of those.
pub fn load_picture(doc: &Document, stream: &Stream, rgb: bool) -> Result<Picture> {
    let dict = &stream.dict;
    if get(doc, dict, b"ImageMask").is_some_and(|m| m.as_bool().is_ok_and(|on| on)) {
        return Err(unsupported("a one-colour stencil picture"));
    }
    let mask = get(doc, dict, b"SMask").and_then(|m| m.as_stream().ok());
    let hard = get(doc, dict, b"Mask").filter(|_| mask.is_none());
    let (raw, own) = rayon::join(|| load_channels(doc, stream, rgb), || mask.map(|mask| load_channels(doc, mask, false)));
    let mut raw = raw?;
    let mut opacity = None;
    if let (Some(mask), Some(own)) = (mask, own) {
        let own = own?;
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
    match hard {
        // A picture of one bit for each pixel, that shows where it is.
        Some(Object::Stream(stencil)) => {
            let shows = stencil_of(doc, stencil)?;
            let (w, h) = (shows.width.max(1), shows.height.max(1));
            let flip = get(doc, &stencil.dict, b"Decode").map(|d| numbers(doc, d)).is_some_and(|d| d.first() == Some(&1.0));
            let opacity: Vec<u8> = (0..raw.width * raw.height)
                .into_par_iter()
                .map(|at| {
                    let (x, y) = (at % raw.width * w / raw.width.max(1), at / raw.width * h / raw.height.max(1));
                    // Ones are left out, unless the other way round.
                    let left_out = (shows.data[y * w + x] == 0) == flip;
                    if left_out { 0 } else { 255 }
                })
                .collect();
            opacity_of(&mut raw, opacity);
        }
        // Colours in these ranges are left out.
        Some(Object::Array(_)) => {
            let ranges = numbers(doc, hard.unwrap());
            if let Some(original) = raw.original.take() {
                let per = ranges.len() / 2;
                let opacity: Vec<u8> = original
                    .par_chunks(per.max(1))
                    .map(|pixel| {
                        let inside = pixel.iter().enumerate().all(|(i, &v)| (ranges[2 * i]..=ranges[2 * i + 1]).contains(&f64::from(v)));
                        if inside { 0 } else { 255 }
                    })
                    .collect();
                if opacity.len() == raw.width * raw.height {
                    opacity_of(&mut raw, opacity);
                }
            }
        }
        _ => {}
    }
    let opacity = match (raw.opacity.take(), opacity) {
        (Some(own), Some(mask)) => Some(own.iter().zip(mask).map(|(&a, b)| (u16::from(a) * u16::from(b) / 255) as u8).collect()),
        (own, mask) => own.or(mask),
    };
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
    /// The values as they were stored, for a picture whose colours were worked out, so that
    /// colours can be left out by their values.
    original: Option<Vec<u8>>,
    /// Where it shows, if a colour of it isn't printed.
    opacity: Option<Vec<u8>>,
}

/// Uses opacity on top of what there is.
fn opacity_of(raw: &mut Raw, new: Vec<u8>) {
    raw.opacity = Some(match raw.opacity.take() {
        Some(old) => old.iter().zip(new).map(|(&a, b)| (u16::from(a) * u16::from(b) / 255) as u8).collect(),
        None => new,
    });
}

/// The ones and zeros of a mask picture, one for each pixel.
fn stencil_of(doc: &Document, stream: &Stream) -> Result<Raw> {
    let dict = &stream.dict;
    let int = |key: &[u8]| get(doc, dict, key).and_then(number).map(|n| n as usize);
    let (Some(width), Some(height)) = (int(b"Width"), int(b"Height")) else {
        return Err("Can't read a picture in this PDF (no size)".into());
    };
    let bytes = unpacked(stream, width * height / 8 + height)?;
    let row = width.div_ceil(8);
    let data = (0..width * height).map(|at| bytes.get(at / width * row + at % width / 8).map_or(0, |b| b >> (7 - at % width % 8) & 1)).collect();
    Ok(Raw { width, height, channels: 1, data, profile: None, original: None, opacity: None })
}

/// The bytes of a picture without its compression. What can be read of a damaged one is
/// kept.
fn unpacked(stream: &Stream, size: usize) -> Result<Vec<u8>> {
    let damaged = |why: &str| format!("Can't read a picture in this PDF ({why})");
    let filters = stream.filters().unwrap_or_default();
    match filters[..] {
        [] => Ok(stream.content.clone()),
        [b"FlateDecode"] => Ok(inflate(&stream.content, size)),
        [b"DCTDecode"] => Err(damaged("a JPEG mask")),
        _ => stream.decompressed_content().map_err(|_| unsupported("an unusual picture format")),
    }
}

/// Unpacks as much as there is, also of a stream that ends too soon or has a bad ending.
fn inflate(packed: &[u8], size: usize) -> Vec<u8> {
    let read = |reader: &mut dyn Read| {
        let mut data = Vec::with_capacity(size);
        let mut chunk = vec![0; 1 << 16];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => data.extend_from_slice(&chunk[..n]),
            }
        }
        data
    };
    let data = read(&mut flate2::read::ZlibDecoder::new(packed));
    if data.len() >= size {
        return data;
    }
    // Some leave out the header.
    let raw = read(&mut flate2::read::DeflateDecoder::new(packed));
    if raw.len() > data.len() { raw } else { data }
}

/// Numbers of fewer or more than 8 bits, as 8 bits. Rows start on a new byte.
fn to_bytes(data: Vec<u8>, bits: usize, per_row: usize, rows: usize, scale: bool) -> Vec<u8> {
    match bits {
        8 => data,
        16 => data.chunks_exact(2).map(|pair| pair[0]).collect(),
        _ => {
            let row_bytes = (per_row * bits).div_ceil(8);
            let most = (1u32 << bits) - 1;
            let mut out = Vec::with_capacity(per_row * rows);
            for y in 0..rows {
                let Some(row) = data.get(y * row_bytes..(y + 1) * row_bytes) else { break };
                let mut reader = Bits::new(row);
                for _ in 0..per_row {
                    let v = reader.take(bits as u32).unwrap_or(0) as u32;
                    out.push(if scale { (v * 255 / most) as u8 } else { v as u8 });
                }
            }
            out
        }
    }
}

fn load_channels(doc: &Document, stream: &Stream, rgb: bool) -> Result<Raw> {
    let dict = &stream.dict;
    let damaged = |why: &str| format!("Can't read a picture in this PDF ({why})");
    let int = |key: &[u8]| get(doc, dict, key).and_then(number).map(|n| n as usize);
    let (Some(width), Some(height)) = (int(b"Width"), int(b"Height")) else {
        return Err(damaged("no size"));
    };
    let is_jpeg = stream.filters().unwrap_or_default() == [b"DCTDecode"];
    let bits = if is_jpeg { 8 } else { int(b"BitsPerComponent").unwrap_or(8) };
    if !matches!(bits, 1 | 2 | 4 | 8 | 16) {
        return Err(unsupported("a picture with an unusual number of bits per colour"));
    }
    let space = match get(doc, dict, b"ColorSpace") {
        Some(space) => ColourSpace::parse(doc, space).ok_or_else(|| unsupported("a picture that isn't CMYK or RGB"))?,
        // Masks have none.
        None => ColourSpace::Plain(Base::Gray),
    };
    let mut profile = None;
    if let Some(Object::Array(list)) = get(doc, dict, b"ColorSpace") {
        let icc = list.get(1).and_then(|s| resolve(doc, s).as_stream().ok());
        let is_icc = list.first().is_some_and(|n| n.as_name().is_ok_and(|n| n == b"ICCBased"));
        profile = icc.filter(|_| is_icc && matches!(space, ColourSpace::Plain(Base::Rgb))).and_then(|s| s.get_plain_content().ok());
    }
    let (components, base) = (space.components(), space.base());
    let channels = base.channels();
    if rgb && base == Base::Cmyk {
        return Err(HAS_INKS.into());
    }
    let plain = matches!(space, ColourSpace::Plain(_));

    let row = (width * components * bits).div_ceil(8);
    let size = row * height;
    let mut data = if is_jpeg {
        let mut decoder = jpeg_decoder::Decoder::new(&stream.content[..]);
        let mut data = decoder.decode().map_err(|e| damaged(&e.to_string()))?;
        let info = decoder.info().ok_or_else(|| damaged("empty JPEG"))?;
        if (usize::from(info.width), usize::from(info.height)) != (width, height) {
            return Err(damaged("the JPEG has the wrong size"));
        }
        if components == 4 {
            // The decoder hands back CMYK the other way round.
            data.par_iter_mut().for_each(|v| *v = 255 - *v);
        }
        data
    } else {
        let parms = get(doc, dict, b"DecodeParms").map(|p| match p {
            Object::Array(list) => list.first().map_or(p, |o| resolve(doc, o)),
            p => p,
        });
        let predictor = parms
            .and_then(|p| p.as_dict().ok())
            .and_then(|p| get(doc, p, b"Predictor").and_then(number))
            .unwrap_or(1.0) as u8;
        let data = unpacked(stream, size + height)?;
        let pixel = (components * bits).div_ceil(8).max(1);
        undo_predictor(data, predictor, row, pixel)
    };
    // What is missing at the end stays empty.
    let empty = if base == Base::Cmyk || !plain { 0 } else { 255 };
    if data.len() < size / 2 {
        return Err(damaged("it is cut short"));
    }
    // What is missing of a damaged picture is left out.
    let missing = (data.len() < size).then(|| {
        let full = data.len() / row.max(1);
        let more = (data.len() % row.max(1)) * 8 / (components * bits).max(1);
        let from = full * width + more.min(width);
        (0..width * height).map(|at| if at < from { 255 } else { 0 }).collect::<Vec<u8>>()
    });
    data.resize(size, empty);

    let indexed = matches!(space, ColourSpace::Indexed { .. });
    let mut data = to_bytes(data, bits, width * components, height, !indexed);
    data.resize(width * height * components, empty);
    let decode = get(doc, dict, b"Decode").map(|d| numbers(doc, d));
    if plain {
        if let Some(decode) = decode {
            if decode.chunks(2).all(|d| *d == [1.0, 0.0]) {
                data.par_iter_mut().for_each(|v| *v = 255 - *v);
            } else if !decode.chunks(2).all(|d| *d == [0.0, 1.0]) {
                return Err(unsupported("a picture with adjusted levels"));
            }
        }
        // Colours that are left out are given by the numbers they are stored as.
        let keyed = bits == 8 && matches!(get(doc, dict, b"Mask"), Some(Object::Array(_)));
        let original = keyed.then(|| data.clone());
        return Ok(Raw { width, height, channels, data, profile, original, opacity: missing });
    }

    // The values as numbers of their own kind of colour.
    let ranges: Vec<[f64; 2]> = (0..components)
        .map(|i| match (&space, &decode) {
            (_, Some(d)) if d.len() >= 2 * components => [d[2 * i], d[2 * i + 1]],
            (ColourSpace::Indexed { .. }, _) => [0.0, ((1u32 << bits) - 1) as f64],
            // Without levels of its own, a picture uses those of its kind of colour.
            (ColourSpace::Lab { .. }, _) if i == 0 => [0.0, 100.0],
            (ColourSpace::Lab { range, .. }, _) => [range[2 * i - 2], range[2 * i - 1]],
            _ => [0.0, 1.0],
        })
        .collect();
    // Numbers of a list are as they were stored, the others from 0 to 255.
    let most = if indexed { ((1u32 << bits) - 1) as f64 } else { 255.0 };
    let value = |i: usize, raw: u8| {
        let [low, high] = ranges[i];
        low + f64::from(raw) / most * (high - low)
    };
    let convert = |pixel: &[u8]| -> [u8; 4] {
        let values: Vec<f64> = pixel.iter().enumerate().map(|(i, &v)| value(i, v)).collect();
        space.to_base(&values).map(|v| (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8)
    };
    let mut out = vec![0; width * height * channels];
    if components == 1 {
        // Few values, worked out once each.
        let table: Vec<[u8; 4]> = (0..=255u8).map(|v| convert(&[v])).collect();
        out.par_chunks_mut(channels).zip(&data).for_each(|(to, &v)| to.copy_from_slice(&table[usize::from(v)][..channels]));
    } else {
        out.par_chunks_mut(channels * width.max(1)).zip(data.par_chunks(components * width.max(1))).for_each(|(to, from)| {
            let mut last: (Vec<u8>, [u8; 4]) = (Vec::new(), [0; 4]);
            for (to, pixel) in to.chunks_mut(channels).zip(from.chunks(components)) {
                if last.0 != pixel {
                    last = (pixel.to_vec(), convert(pixel));
                }
                to.copy_from_slice(&last.1[..channels]);
            }
        });
    }
    let opacity = if space.is_nothing() { Some(vec![0; width * height]) } else { missing };
    Ok(Raw { width, height, channels, data: out, profile, original: Some(data), opacity })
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
            // Every row moves back over the bytes that tell how it was stored.
            let rows = data.len() / (row + 1);
            let nothing = vec![0; row];
            for y in 0..rows {
                let (from, to) = (y * (row + 1), y * row);
                let kind = data[from];
                data.copy_within(from + 1..from + 1 + row, to);
                let (before, now) = data[..to + row].split_at_mut(to);
                let above = if y > 0 { &before[to - row..] } else { &nothing[..] };
                undo_row(kind, now, above, pixel);
            }
            data.truncate(rows * row);
            data
        }
        _ => data,
    }
}

fn undo_row(kind: u8, now: &mut [u8], above: &[u8], pixel: usize) {
    match kind {
        1 => (pixel..now.len()).for_each(|i| now[i] = now[i].wrapping_add(now[i - pixel])),
        2 => now.iter_mut().zip(above).for_each(|(now, above)| *now = now.wrapping_add(*above)),
        3 => {
            for i in 0..now.len() {
                let left = if i >= pixel { now[i - pixel] } else { 0 };
                now[i] = now[i].wrapping_add(((u16::from(left) + u16::from(above[i])) / 2) as u8);
            }
        }
        4 => {
            let (first, _) = now.split_at_mut(pixel.min(above.len()));
            first.iter_mut().zip(above).for_each(|(now, above)| *now = now.wrapping_add(*above));
            for i in pixel..now.len() {
                now[i] = now[i].wrapping_add(paeth(now[i - pixel], above[i], above[i - pixel]));
            }
        }
        _ => {}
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_differences_are_undone() {
        let (row, pixel) = (12, 3);
        let real: Vec<u8> = (0..row * 6).map(|i| (i * i * 7 % 251) as u8).collect();
        let mut stored = Vec::new();
        for (y, kind) in [0, 1, 2, 3, 4, 4].into_iter().enumerate() {
            stored.push(kind);
            for x in 0..row {
                let at = |dx: usize, dy: usize| if x >= dx && y >= dy { real[(y - dy) * row + x - dx] } else { 0 };
                let (left, above, corner) = (at(pixel, 0), at(0, 1), if x >= pixel { at(pixel, 1) } else { 0 });
                let guess = match kind {
                    1 => left,
                    2 => above,
                    3 => ((u16::from(left) + u16::from(above)) / 2) as u8,
                    4 => paeth(left, above, corner),
                    _ => 0,
                };
                stored.push(real[y * row + x].wrapping_sub(guess));
            }
        }
        assert_eq!(undo_predictor(stored, 15, row, pixel), real);
    }
}
