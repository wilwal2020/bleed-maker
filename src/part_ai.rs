//! One logo of a file is cleaned up by the AI and put back where it was: the logo is cut
//! out on its own, sent, and what comes back replaces it in a new copy of the file. The
//! original is never changed.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use image::{RgbaImage, imageops::FilterType};

use crate::{
    ai_worker::{edge_colour, png, with_dpi, write},
    gemini::Size,
    image_file,
    logos::Logos,
    paste,
    single::Source,
};

/// The most pixels the new file may have, as the whole picture is made larger with the logo.
const MOST: f64 = 60_000_000.0;
/// How much larger the new file is made at most.
const LARGER: f64 = 4.0;

/// A logo that was sent, and how to put it back.
pub struct Job {
    /// The file it is a logo of.
    pub file: PathBuf,
    /// Which part of the logo, or all of it.
    pub part: Option<usize>,
    /// What was sent.
    pub crop: PathBuf,
    source: Arc<Source>,
    /// Left, top, right and bottom of what was sent, in pixels of the file.
    area: [u32; 4],
    /// Which pixels there belong to the logo.
    mask: Vec<bool>,
    /// What is behind the logos.
    back: [u8; 4],
}

/// The pixels of the file as they look, with what was deleted from it taken away.
fn whole(file: &Path, source: &Source) -> RgbaImage {
    let sheet = source.preview.sheet();
    let size = (sheet.width as u32, sheet.height as u32);
    if !source.is_drawn()
        && let Ok(opened) = image_file::open(file)
    {
        let picture = opened.to_screen();
        if picture.dimensions() == size {
            return picture;
        }
    }
    let pixels = (0..sheet.width * sheet.height).flat_map(|at| sheet.visible(at)).collect();
    RgbaImage::from_raw(size.0, size.1, pixels).expect("as many pixels as the sheet")
}

/// Cuts out one logo of the file, or all of it, with nothing else around it. `logos` and
/// `logo` are those of a size it was made in, and where the logo is on that.
pub fn cut(file: &Path, source: Arc<Source>, logos: &Logos, logo: [usize; 4], part: Option<usize>) -> Result<(Job, Size), String> {
    let picture = whole(file, &source);
    let (w, h) = picture.dimensions();
    let own = source.logo.map(|v| v as f64);
    let made = logo.map(|v| v as f64);
    // Pixels of the file for one of the size.
    let times = [(own[2] - own[0]) / (made[2] - made[0]).max(1.0), (own[3] - own[1]) / (made[3] - made[1]).max(1.0)];
    let to_file = |x: f64, y: f64| [own[0] + (x - made[0]) * times[0], own[1] + (y - made[1]) * times[1]];
    let box_of = match part {
        Some(part) if part < logos.count() => logos.area(part).map(|v| v as f64),
        Some(_) => return Err("This part of the logo is gone. Click it again".into()),
        None => made,
    };
    let [left, top] = to_file(box_of[0], box_of[1]);
    let [right, bottom] = to_file(box_of[2], box_of[3]);
    let margin = ((right - left).max(bottom - top) * 0.04).max(6.0);
    let area = [
        (left - margin).floor().clamp(0.0, f64::from(w)) as u32,
        (top - margin).floor().clamp(0.0, f64::from(h)) as u32,
        (right + margin).ceil().clamp(0.0, f64::from(w)) as u32,
        (bottom + margin).ceil().clamp(0.0, f64::from(h)) as u32,
    ];
    let (cw, ch) = (area[2] - area[0], area[3] - area[1]);
    if cw < 2 || ch < 2 {
        return Err("This logo is too small to send".into());
    }
    // The logo, and pixels right beside it, so that its soft edge goes too.
    let mask: Vec<bool> = (0..ch)
        .flat_map(|y| (0..cw).map(move |x| (x, y)))
        .map(|(x, y)| {
            let Some(part) = part else { return true };
            let (fx, fy) = (f64::from(area[0] + x) + 0.5, f64::from(area[1] + y) + 0.5);
            let (mx, my) = (made[0] + (fx - own[0]) / times[0], made[1] + (fy - own[1]) / times[1]);
            logos.near(mx as f32, my as f32) == Some(part)
        })
        .collect();
    let see_through = picture.pixels().any(|pixel| pixel.0[3] < 250);
    let back = if see_through { [0; 4] } else { edge_colour(&picture) };
    let crop = RgbaImage::from_fn(cw, ch, |x, y| match mask[(y * cw + x) as usize] {
        true => *picture.get_pixel(area[0] + x, area[1] + y),
        false => image::Rgba(back),
    });
    drop(picture);
    let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "logo".into());
    let name = match part {
        Some(part) => format!("{stem} part {} for AI.png", part + 1),
        None => format!("{stem} for AI.png"),
    };
    let crop_file = paste::keep_file(&name, &png(&crop)?).map_err(|e| format!("Can't keep the logo to send ({e})"))?;
    // Large enough to come back sharper than it went.
    let longest = cw.max(ch) * 2;
    let size = [Size::One, Size::Two, Size::Four].into_iter().find(|size| size.pixels() >= longest).unwrap_or(Size::Four);
    Ok((Job { file: file.to_owned(), part, crop: crop_file, source, area, mask, back }, size))
}

/// Puts what came back where the logo was, in a new file beside the original, which is
/// made larger if the new logo has more pixels than the old one had.
pub fn put_back(job: &Job, result: &Path) -> Result<PathBuf, String> {
    let came = image::open(result).map_err(|e| format!("The cleaned-up logo can't be opened ({e})"))?.into_rgba8();
    let mut picture = whole(&job.file, &job.source);
    let (w, h) = picture.dimensions();
    let [left, top, right, bottom] = job.area;
    let (cw, ch) = (right - left, bottom - top);
    let more = f64::from(came.width()) / f64::from(cw);
    let room = (MOST / (f64::from(w) * f64::from(h))).sqrt();
    let times = more.min(LARGER).min(room).max(1.0);
    let times = if times < 1.05 { 1.0 } else { times };
    let scale = |v: u32| (f64::from(v) * times).round() as u32;
    if times > 1.0 {
        picture = image::imageops::resize(&picture, scale(w), scale(h), FilterType::Lanczos3);
    }
    let area = [left, top, right, bottom].map(scale);
    let (aw, ah) = (area[2] - area[0], area[3] - area[1]);
    let came = image::imageops::resize(&came, aw, ah, FilterType::Lanczos3);
    for y in 0..ah {
        for x in 0..aw {
            // Which pixel of the mask this is.
            let (mx, my) = (((f64::from(x) + 0.5) / times) as u32, ((f64::from(y) + 0.5) / times) as u32);
            if !job.mask[(my.min(ch - 1) * cw + mx.min(cw - 1)) as usize] {
                continue;
            }
            let new = came.get_pixel(x, y).0;
            let pixel = picture.get_pixel_mut(area[0] + x, area[1] + y);
            pixel.0 = over(new, job.back);
        }
    }
    drop(came);
    let stem = job.file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "logo".into());
    let folder = job.file.parent().map(Path::to_owned).unwrap_or_default();
    let named = |n: u32| match n {
        1 => folder.join(format!("{stem} (AI cleaned logo).png")),
        n => folder.join(format!("{stem} (AI cleaned logo {n}).png")),
    };
    let target = (1..1000).map(named).find(|path| !path.exists()).unwrap_or_else(|| named(1000));
    let dpi = job.source.dpi() * times;
    write(&target, &with_dpi(png(&picture)?, dpi))
}

/// A pixel on top of what is behind it.
fn over(top: [u8; 4], back: [u8; 4]) -> [u8; 4] {
    let (a, b) = (f32::from(top[3]) / 255.0, f32::from(back[3]) / 255.0);
    let out = a + b * (1.0 - a);
    if out <= 0.0 {
        return [0; 4];
    }
    let mix = |i: usize| ((f32::from(top[i]) * a + f32::from(back[i]) * b * (1.0 - a)) / out).round() as u8;
    [mix(0), mix(1), mix(2), (out * 255.0).round() as u8]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::single::Choices;

    /// Two logos side by side; the right one is sent and comes back blue, and only that
    /// one changes.
    #[test]
    fn one_logo_is_cleaned_and_put_back_where_it_was() {
        let folder = std::env::temp_dir().join(format!("bleed-maker part ai {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("two logos.png");
        let red = image::Rgba([220, 30, 40, 255]);
        let picture = RgbaImage::from_fn(600, 200, |x, y| {
            let inside = (40..240).contains(&x) || (360..560).contains(&x);
            if inside && (40..160).contains(&y) { red } else { image::Rgba([0; 4]) }
        });
        picture.save(&file).unwrap();
        let source = Arc::new(Source::open(&file, false).unwrap());
        let choices = Choices { size: source.own_size(false, 0.2, true), fix: crate::bleed::Fix::nothing(0), trim: true, like: None, extra: 0 };
        let (sheet, logo) = source.place(&choices).unwrap();
        let logos = Logos::find(&sheet);
        assert_eq!(logos.count(), 2);
        let right = (0..2).max_by_key(|&part| logos.area(part)[0]).unwrap();
        let (job, size) = cut(&file, source, &logos, logo, Some(right)).unwrap();
        assert_eq!(size, Size::One);
        // Only the right logo is sent, with nothing around it.
        let sent = image::open(&job.crop).unwrap().into_rgba8();
        assert!(sent.width() < 300, "{}", sent.width());
        assert_eq!(sent.get_pixel(sent.width() / 2, sent.height() / 2).0, red.0);
        // What comes back: twice as large, blue, with nothing around it.
        let back = RgbaImage::from_fn(sent.width() * 2, sent.height() * 2, |x, y| {
            let (x, y) = (x / 2, y / 2);
            let inside = x > 10 && y > 10 && x + 10 < sent.width() && y + 10 < sent.height() && sent.get_pixel(x, y).0 == red.0;
            if inside { image::Rgba([20, 40, 220, 255]) } else { image::Rgba([0; 4]) }
        });
        let came = folder.join("came back.png");
        back.save(&came).unwrap();
        let new = put_back(&job, &came).unwrap();
        let result = image::open(&new).unwrap().into_rgba8();
        assert_eq!(result.dimensions(), (1200, 400), "made larger with the logo");
        assert!(new.file_name().unwrap().to_string_lossy().contains("AI cleaned logo"));
        let opened = image_file::open(&new).unwrap();
        assert!((opened.dpi - job.source.dpi() * 2.0).abs() < 1.0, "as large on paper: {}", opened.dpi);
        // The left one is as it was, the right one is blue, and between them there is nothing.
        assert_eq!(result.get_pixel(280, 200).0, red.0);
        let blue = result.get_pixel(920, 200).0;
        assert!(blue[2] > 200 && blue[0] < 40, "{blue:?}");
        assert_eq!(result.get_pixel(600, 200).0[3], 0);
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::remove_file(&job.crop).ok();
    }
}
