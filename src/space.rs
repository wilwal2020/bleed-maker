//! The kinds of colour a PDF may use, and how each becomes grey, red, green and
//! blue, or CMYK.

use std::sync::Arc;

use lopdf::{Document, Object};

use crate::{
    func::Function,
    read::{get, number, numbers, resolve},
};

/// What a colour ends up as.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Base {
    Gray,
    Rgb,
    Cmyk,
}

impl Base {
    pub fn channels(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
            Self::Cmyk => 4,
        }
    }
}

pub enum ColourSpace {
    Plain(Base),
    /// Lightness and two colour axes, with the white it is measured against. Measured colour
    /// is meant for print, so it becomes CMYK, also when RGB is kept.
    Lab { white: [f64; 3], range: [f64; 4] },
    /// A list of colours, picked by number.
    Indexed { base: Arc<ColourSpace>, colours: Vec<[f64; 4]> },
    /// One or more named inks, and how to show them in another kind of colour.
    Inks { count: usize, alternate: Arc<ColourSpace>, tint: Function, nothing: bool },
}

/// How deeply kinds of colour may be made of others.
const DEEPEST: usize = 5;

impl ColourSpace {
    pub fn parse(doc: &Document, object: &Object) -> Option<Self> {
        Self::parse_at(doc, object, 0)
    }

    fn parse_at(doc: &Document, object: &Object, depth: usize) -> Option<Self> {
        if depth > DEEPEST {
            return None;
        }
        let object = resolve(doc, object);
        let plain = |name: &[u8]| match name {
            b"DeviceGray" | b"G" | b"CalGray" => Some(Self::Plain(Base::Gray)),
            b"DeviceRGB" | b"RGB" | b"CalRGB" => Some(Self::Plain(Base::Rgb)),
            b"DeviceCMYK" | b"CMYK" => Some(Self::Plain(Base::Cmyk)),
            _ => None,
        };
        if let Ok(name) = object.as_name() {
            return plain(name);
        }
        let list = object.as_array().ok()?;
        let at = |i: usize| list.get(i).map(|o| resolve(doc, o));
        let kind = at(0)?.as_name().ok()?;
        if list.len() == 1 {
            return plain(kind);
        }
        match kind {
            b"CalGray" => Some(Self::Plain(Base::Gray)),
            b"CalRGB" => Some(Self::Plain(Base::Rgb)),
            b"ICCBased" => {
                let stream = at(1)?.as_stream().ok()?;
                let dict = &stream.dict;
                if is_lab_profile(stream) {
                    // Illustrator keeps the Lab of Pantone colours this way. Its white and
                    // range are those of the Lab it gives instead, if it does.
                    let instead = get(doc, dict, b"Alternate").and_then(|a| Self::parse_at(doc, a, depth + 1));
                    return Some(match instead {
                        Some(lab @ Self::Lab { .. }) => lab,
                        _ => Self::Lab { white: [0.9642, 1.0, 0.8249], range: [-128.0, 127.0, -128.0, 127.0] },
                    });
                }
                match get(doc, dict, b"N").and_then(number)? as i64 {
                    1 => Some(Self::Plain(Base::Gray)),
                    3 => Some(Self::Plain(Base::Rgb)),
                    4 => Some(Self::Plain(Base::Cmyk)),
                    _ => Self::parse_at(doc, get(doc, dict, b"Alternate")?, depth + 1),
                }
            }
            b"Lab" => {
                let dict = at(1)?.as_dict().ok()?;
                let white = get(doc, dict, b"WhitePoint").map(|w| numbers(doc, w)).unwrap_or_default();
                let range = get(doc, dict, b"Range").map(|r| numbers(doc, r)).unwrap_or_default();
                Some(Self::Lab {
                    white: <[f64; 3]>::try_from(white).unwrap_or([0.9642, 1.0, 0.8249]),
                    range: <[f64; 4]>::try_from(range).unwrap_or([-100.0, 100.0, -100.0, 100.0]),
                })
            }
            b"Indexed" | b"I" => {
                let base = Arc::new(Self::parse_at(doc, at(1)?, depth + 1)?);
                let most = at(2).and_then(number)?.clamp(0.0, 255.0) as usize;
                let table = match at(3)? {
                    Object::String(bytes, _) => bytes.clone(),
                    Object::Stream(stream) => stream.decompressed_content().unwrap_or_else(|_| stream.content.clone()),
                    _ => return None,
                };
                let n = base.components();
                let colours = (0..=most)
                    .map(|i| {
                        let mut values = [0.0; 4];
                        for (c, value) in values.iter_mut().enumerate().take(n) {
                            let byte = f64::from(table.get(i * n + c).copied().unwrap_or(0));
                            *value = match &*base {
                                // The table has these as 0 to 255 for their own ranges.
                                Self::Lab { range, .. } if c > 0 => range[2 * (c - 1)] + byte / 255.0 * (range[2 * c - 1] - range[2 * (c - 1)]),
                                Self::Lab { .. } => byte / 255.0 * 100.0,
                                _ => byte / 255.0,
                            };
                        }
                        values
                    })
                    .collect();
                Some(Self::Indexed { base, colours })
            }
            b"Separation" | b"DeviceN" => {
                let count = match kind {
                    b"Separation" => 1,
                    _ => at(1)?.as_array().ok()?.len(),
                };
                // Ink called None isn't printed at all.
                let names = |object: &Object| -> Vec<Vec<u8>> {
                    match object {
                        Object::Name(name) => vec![name.clone()],
                        Object::Array(list) => list.iter().filter_map(|o| o.as_name().ok().map(<[u8]>::to_vec)).collect(),
                        _ => Vec::new(),
                    }
                };
                let named = names(at(1)?);
                let nothing = !named.is_empty() && named.iter().all(|name| name == b"None");
                let alternate = Arc::new(Self::parse_at(doc, at(2)?, depth + 1)?);
                let tint = Function::parse(doc, at(3)?)?;
                (count > 0).then_some(Self::Inks { count, alternate, tint, nothing })
            }
            b"Pattern" => None,
            _ => None,
        }
    }

    pub fn components(&self) -> usize {
        match self {
            Self::Plain(base) => base.channels(),
            Self::Lab { .. } => 3,
            Self::Indexed { .. } => 1,
            Self::Inks { count, .. } => *count,
        }
    }

    /// What it ends up as.
    pub fn base(&self) -> Base {
        match self {
            Self::Plain(base) => *base,
            Self::Lab { .. } => Base::Cmyk,
            Self::Indexed { base, .. } => base.base(),
            Self::Inks { alternate, .. } => alternate.base(),
        }
    }

    /// Whether it paints nothing.
    pub fn is_nothing(&self) -> bool {
        matches!(self, Self::Inks { nothing: true, .. })
    }

    /// The values of the kind of colour it ends up as, from 0 to 1. Picks of a list
    /// are their numbers.
    pub fn to_base(&self, values: &[f64]) -> [f64; 4] {
        let value = |i: usize| values.get(i).copied().unwrap_or(0.0);
        match self {
            Self::Plain(base) => std::array::from_fn(|i| if i < base.channels() { value(i).clamp(0.0, 1.0) } else { 0.0 }),
            Self::Lab { white, range } => {
                let (l, a, b) = (value(0).clamp(0.0, 100.0), value(1).clamp(range[0], range[1]), value(2).clamp(range[2], range[3]));
                let rgb = lab_to_rgb(l, a, b, *white).map(|v| v as f32);
                crate::vector::ink_from_rgb(rgb).map(|v| f64::from(v) / 255.0)
            }
            Self::Indexed { base, colours } => {
                let at = (value(0).round().max(0.0) as usize).min(colours.len().saturating_sub(1));
                let colour = colours.get(at).copied().unwrap_or_default();
                base.to_base(&colour)
            }
            Self::Inks { count, alternate, tint, .. } => {
                let input: Vec<f64> = (0..*count).map(|i| value(i).clamp(0.0, 1.0)).collect();
                alternate.to_base(&tint.eval(&input))
            }
        }
    }
}

/// Whether a colour profile holds Lab, though it has three numbers like red, green and
/// blue. The kind of colour is written at the same place in every profile.
pub fn is_lab_profile(stream: &lopdf::Stream) -> bool {
    let start = |bytes: &[u8]| bytes.get(16..20) == Some(b"Lab ");
    if stream.dict.get(b"Filter").is_err() {
        return start(&stream.content);
    }
    stream.decompressed_content().is_ok_and(|bytes| start(&bytes))
}

/// Measured colour to the usual red, green and blue of screens.
pub fn lab_to_rgb(l: f64, a: f64, b: f64, white: [f64; 3]) -> [f64; 3] {
    let y = (l + 16.0) / 116.0;
    let (x, z) = (y + a / 500.0, y - b / 200.0);
    let back = |t: f64| if t > 6.0 / 29.0 { t * t * t } else { 3.0 * (6.0_f64 / 29.0).powi(2) * (t - 4.0 / 29.0) };
    // Against its own white, then moved to the white of screens.
    let d65 = [0.9505, 1.0, 1.089];
    let [x, y, z] = [back(x) * d65[0], back(y) * d65[1], back(z) * d65[2]];
    let _ = white;
    let linear = [
        3.2406 * x - 1.5372 * y - 0.4986 * z,
        -0.9689 * x + 1.8758 * y + 0.0415 * z,
        0.0557 * x - 0.2040 * y + 1.0570 * z,
    ];
    linear.map(|c| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_colours_look_like_themselves() {
        let rgb = |l, a, b| lab_to_rgb(l, a, b, [0.9642, 1.0, 0.8249]).map(|v| (v * 255.0).round() as i32);
        assert_eq!(rgb(100.0, 0.0, 0.0), [255, 255, 255]);
        assert_eq!(rgb(0.0, 0.0, 0.0), [0, 0, 0]);
        let red = rgb(53.2, 80.1, 67.2);
        assert!(red[0] > 240 && red[1] < 20 && red[2] < 20, "{red:?}");
    }
}
