//! Starts the bleed of one logo a few pixels further in than its edge.
//!
//! Artwork that was cut out from a background keeps a rim in which its own colour is
//! mixed with that background. Right behind it are the real colours. Those are carried
//! outwards, over the rim as well, so that the logo keeps its size.

use rayon::prelude::*;

use crate::{
    bleed::{Ink, Ring, RingPixel, colours_of, ring_of},
    logos::Logos,
    near::{BAND, in_bands, nearest},
    sheet::{Pixel, Sheet},
};

/// Opacity from which the artwork is solid.
const SOLID: u8 = 200;

/// `inks` has the colours of the bleed at each pixel of the ring, of which the logo has
/// those in `own`. The sheet is part of a larger one, from `corner`.
/// Gives the pixels of the sheet that change, in reading order.
pub fn start_further_in(
    sheet: &Sheet,
    shape: &[bool],
    ring: &Ring,
    own: &[usize],
    inks: &mut [Ink],
    depth: usize,
    (logos, logo, corner): (&Logos, usize, [usize; 2]),
) -> Vec<(usize, Pixel)> {
    if own.is_empty() || depth == 0 {
        return Vec::new();
    }
    let reach = 2 * depth + 3;
    let edge = || own.iter().map(|&i| ring.pixels[i]);
    let room = reach + 2;
    let left = (edge().map(|p| p.x).min().unwrap_or(0) as usize).saturating_sub(room);
    let top = (edge().map(|p| p.y).min().unwrap_or(0) as usize).saturating_sub(room);
    let right = (edge().map(|p| p.x).max().unwrap_or(0) as usize + room + 1).min(sheet.width);
    let bottom = (edge().map(|p| p.y).max().unwrap_or(0) as usize + room + 1).min(sheet.height);
    let (wide, high) = (right - left, bottom - top);

    let edge: Vec<RingPixel> = edge().map(|p| RingPixel { x: p.x - left as u32, y: p.y - top as u32 }).collect();
    let edge = Ring::new(edge, high);
    // What is not in the rim. A part that is thinner than that keeps its middle.
    let least = depth as f32 - 0.5;
    let around = depth + 1;
    let mut stays = vec![false; wide * high];
    let bands = stays.par_chunks_mut(BAND * wide).enumerate().map_init(Default::default, |(far, is_logo): &mut (Vec<_>, Vec<bool>), (band, stays)| {
        let rows = (band * BAND).saturating_sub(around)..((band + 1) * BAND + around).min(high);
        // Squared distance of every pixel of the logo to its outermost ones.
        nearest(far, &edge, wide, rows.clone(), reach);
        is_logo.resize(rows.len() * wide, false);
        for (y, row) in rows.clone().zip(is_logo.chunks_mut(wide)) {
            logos.row_of(logo, left + corner[0], y + top + corner[1], row);
            let shape = &shape[(y + top) * sheet.width + left..][..wide];
            row.iter_mut().zip(shape).for_each(|(is_logo, shape)| *is_logo &= shape);
        }
        let far = |x: usize, y: usize| far[(y - rows.start) * wide + x].0 as f32;
        let is_logo = |x: usize, y: usize| is_logo[(y - rows.start) * wide + x];
        let mut rim = Vec::new();
        for (i, stays) in stays.iter_mut().enumerate() {
            let (x, y) = (i % wide, band * BAND + i / wide);
            if !is_logo(x, y) {
                continue;
            }
            let own = far(x, y);
            let mut beside = (y.saturating_sub(around)..(y + around + 1).min(high))
                .flat_map(|row| (x.saturating_sub(around)..(x + around + 1).min(wide)).map(move |column| (column, row)));
            *stays = own >= least * least || beside.all(|(x, y)| far(x, y).sqrt() <= own.sqrt() + 0.5 || !is_logo(x, y));
            if !*stays {
                rim.push((x, y));
            }
        }
        rim
    });
    let rim: Vec<(usize, usize)> = bands.collect::<Vec<_>>().concat();

    let inner_ring = ring_of(&stays, wide);
    let inner = |at: usize| {
        let [c, m, ye, k, opacity] = sheet.pixels[(at / wide + top) * sheet.width + at % wide + left];
        if stays[at] { [c, m, ye, k, opacity.max(SOLID)] } else { [0; 5] }
    };
    let colours = colours_of(inner, &stays, [wide, high], &inner_ring);
    // Every pixel of the edge and the rim gets the nearest of those.
    let place = |&i: &usize| (ring.pixels[i].x as usize - left, ring.pixels[i].y as usize - top);
    let found = in_bands(&inner_ring, [wide, high], reach, |rows, from| {
        let colour_at = |(x, y): (usize, usize)| {
            let (far, number) = from[(y - rows.start) * wide + x];
            (far < u32::MAX).then(|| colours[number as usize])
        };
        let own = &own[own.partition_point(|i| place(i).1 < rows.start)..own.partition_point(|i| place(i).1 < rows.end)];
        let rim = &rim[rim.partition_point(|p| p.1 < rows.start)..rim.partition_point(|p| p.1 < rows.end)];
        let edge = own.iter().filter_map(|i| Some((*i, colour_at(place(i))?)));
        let rim = rim.iter().filter_map(|&(x, y)| {
            let [c, m, ye, k] = colour_at((x, y))?;
            let at = (y + top) * sheet.width + x + left;
            Some((at, [c, m, ye, k, sheet.pixels[at][4]]))
        });
        (edge.collect::<Vec<_>>(), rim.collect::<Vec<_>>())
    });
    let mut changed = Vec::new();
    for (edge, rim) in found {
        edge.into_iter().for_each(|(i, ink)| inks[i] = ink);
        changed.extend(rim);
    }
    changed
}

#[cfg(test)]
mod tests {
    use crate::{
        bleed::{Fix, add_bleed},
        logos::Logos,
        sheet::{Pixel, Sheet},
    };

    const BLUE: Pixel = [220, 180, 40, 60, 255];
    const GOLD: Pixel = [20, 90, 220, 10, 255];

    /// A blue block with two pixels of leftovers all around, which get lighter and darker,
    /// and a thin line that sticks out of it.
    fn block() -> Sheet {
        let mut sheet = Sheet::new(300, 260);
        for y in 50..200 {
            for x in 50..250 {
                let edge = (x - 50).min(249 - x).min(y - 50).min(199 - y);
                let part = if edge < 2 { (x * 5 + y * 3) % 10 } else { 10 };
                let ink = |own: u8| (usize::from(own) * part / 10) as u8;
                sheet.pixels[y * 300 + x] = [ink(BLUE[0]), ink(BLUE[1]), ink(BLUE[2]), ink(BLUE[3]), 255];
            }
        }
        for y in 200..225 {
            (148..151).for_each(|x| sheet.pixels[y * 300 + x] = GOLD);
        }
        sheet
    }

    #[test]
    fn the_bleed_starts_behind_the_rim_and_the_logo_keeps_its_size() {
        let original = block();
        let logos = Logos::find(&original);
        let made = |skip| {
            let mut sheet = original.clone();
            add_bleed(&mut sheet, 12.0, &logos, &[Fix { skip, ..Fix::nothing(0) }]);
            sheet.pixels
        };
        let (none, skipped) = (made(0), made(3));
        // The same pixels have bleed.
        assert!(none.iter().zip(&skipped).all(|(a, b)| a[4] == b[4]));
        let close = |a: Pixel, b: Pixel| (0..5).all(|i| a[i].abs_diff(b[i]) <= 3);
        // The rim and the bleed are blue at the top, where they were not.
        let top = |pixels: &[Pixel]| (42..52).all(|y| (60..240).all(|x| close(pixels[y * 300 + x], BLUE)));
        assert!(!top(&none) && top(&skipped));
        // What is further in stays as it was.
        assert!((55..195).all(|y| (55..245).all(|x| skipped[y * 300 + x] == original.pixels[y * 300 + x])));
        // A part that is thinner than that keeps its colour.
        assert!((210..225).all(|y| close(skipped[y * 300 + 149], GOLD) && close(skipped[y * 300 + 158], GOLD)));
    }
}
