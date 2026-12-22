//! Makes pictures larger or smaller: exactly what `image::imageops::resize` makes, but on all
//! cores, and without a copy of the picture with 16 bytes for every pixel.

use image::{GrayImage, RgbaImage, imageops::FilterType};
use rayon::prelude::*;

pub fn colours(picture: &RgbaImage, wide: u32, high: u32, filter: FilterType) -> RgbaImage {
    let pixels = resized::<4>(picture.as_raw(), picture.dimensions(), (wide, high), filter);
    RgbaImage::from_raw(wide, high, pixels).expect("it was made for this size")
}

pub fn grey(picture: &GrayImage, wide: u32, high: u32, filter: FilterType) -> GrayImage {
    let pixels = resized::<1>(picture.as_raw(), picture.dimensions(), (wide, high), filter);
    GrayImage::from_raw(wide, high, pixels).expect("it was made for this size")
}

/// How much something this far away counts, and from where on it doesn't count at all.
fn kernel(filter: FilterType) -> (fn(f32) -> f32, f32) {
    fn sinc(t: f32) -> f32 {
        let a = t * std::f32::consts::PI;
        if t == 0.0 { 1.0 } else { a.sin() / a }
    }
    match filter {
        FilterType::Nearest => (|_| 1.0, 0.0),
        FilterType::Triangle => (|x| if x.abs() < 1.0 { 1.0 - x.abs() } else { 0.0 }, 1.0),
        FilterType::CatmullRom => {
            let cubic = |x: f32| {
                let a = x.abs();
                let k = if a < 1.0 {
                    9.0 * a.powi(3) + -15.0 * a.powi(2) + 6.0
                } else if a < 2.0 {
                    -3.0 * a.powi(3) + 15.0 * a.powi(2) + -24.0 * a + 12.0
                } else {
                    0.0
                };
                k / 6.0
            };
            (cubic, 2.0)
        }
        FilterType::Gaussian => (|x| ((2.0 * std::f32::consts::PI).sqrt() * 0.5).recip() * (-x.powi(2) / (2.0 * 0.5_f32.powi(2))).exp(), 3.0),
        FilterType::Lanczos3 => (|x| if x.abs() < 3.0 { sinc(x) * sinc(x / 3.0) } else { 0.0 }, 3.0),
    }
}

/// Which of the old rows or columns make up a new one: the first of them, and how much each
/// counts.
fn parts(old: u32, new: u32, (kernel, support): (fn(f32) -> f32, f32)) -> Vec<(usize, Vec<f32>)> {
    let ratio = old as f32 / new as f32;
    let wider = if ratio < 1.0 { 1.0 } else { ratio };
    let reach = support * wider;
    let one = |at: u32| {
        let middle = (at as f32 + 0.5) * ratio;
        let first = ((middle - reach).floor() as i64).clamp(0, i64::from(old) - 1);
        let end = ((middle + reach).ceil() as i64).clamp(first + 1, i64::from(old));
        let middle = middle - 0.5;
        let mut counts: Vec<f32> = (first..end).map(|i| kernel((i as f32 - middle) / wider)).collect();
        let all = counts.iter().fold(0.0, |sum, count| sum + count);
        counts.iter_mut().for_each(|count| *count /= all);
        (first as usize, counts)
    };
    (0..new).into_par_iter().map(one).collect()
}

fn resized<const N: usize>(old: &[u8], (w, h): (u32, u32), (wide, high): (u32, u32), filter: FilterType) -> Vec<u8> {
    let mut out = vec![0; wide as usize * high as usize * N];
    if w == 0 || h == 0 || out.is_empty() {
        return out;
    }
    if (w, h) == (wide, high) {
        out.copy_from_slice(old);
        return out;
    }
    let kernel = kernel(filter);
    let (rows, columns) = (parts(h, high, kernel), parts(w, wide, kernel));
    let long = w as usize * N;
    out.par_chunks_mut(wide as usize * N).zip(&rows).for_each_init(Vec::new, |row, (out, (first, counts))| {
        // First the old rows become one, then that is made wider or narrower.
        row.clear();
        row.resize(long, 0.0_f32);
        for (i, &count) in counts.iter().enumerate() {
            let old = &old[(first + i) * long..][..long];
            row.iter_mut().zip(old).for_each(|(sum, &v)| *sum += f32::from(v) * count);
        }
        let (pixels, _) = row.as_chunks::<N>();
        for (out, (first, counts)) in out.as_chunks_mut::<N>().0.iter_mut().zip(&columns) {
            let mut sum = [0.0_f32; N];
            for (pixel, &count) in pixels[*first..].iter().zip(counts) {
                sum.iter_mut().zip(pixel).for_each(|(sum, v)| *sum += v * count);
            }
            *out = sum.map(whole);
        }
    });
    out
}

/// The nearest whole number from 0 to 255, and the larger one from halfway on.
fn whole(v: f32) -> u8 {
    let v = v.clamp(0.0, 255.0);
    let down = v as i32;
    (down + i32::from(v - down as f32 >= 0.5)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_makes_what_the_library_makes() {
        let mut number = 7_u32;
        let mut noise = || {
            number = number.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (number >> 24) as u8
        };
        let picture = RgbaImage::from_fn(61, 47, |x, _| image::Rgba(if x > 40 { [255, 0, 255, 255] } else { [noise(), noise(), noise(), noise()] }));
        let mask = GrayImage::from_fn(61, 47, |x, y| image::Luma([picture.get_pixel(x, y).0[1]]));
        for filter in [FilterType::Nearest, FilterType::Triangle, FilterType::CatmullRom, FilterType::Gaussian, FilterType::Lanczos3] {
            for (wide, high) in [(61, 47), (183, 141), (20, 15), (60, 48), (1, 1), (300, 9), (13, 200)] {
                let right = image::imageops::resize(&picture, wide, high, filter);
                assert!(colours(&picture, wide, high, filter) == right, "{filter:?} to {wide} x {high}");
                let right = image::imageops::resize(&mask, wide, high, filter);
                assert!(grey(&mask, wide, high, filter) == right, "grey {filter:?} to {wide} x {high}");
            }
        }
    }

    #[test]
    fn halves_are_rounded_up() {
        assert_eq!([-3.0, 0.49999997, 0.5, 1.4999999, 254.5, 300.0].map(whole), [0, 0, 1, 1, 255, 255]);
    }
}
