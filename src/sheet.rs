//! The whole print sheet as pixels.

/// Every sheet is worked on at this resolution, the same as Photoshop saves.
pub const DPI: f64 = 300.0;

/// Cyan, magenta, yellow, black and opacity. The inks are not scaled by the
/// opacity, so a half see-through pink pixel still holds the full pink.
pub type Pixel = [u8; 5];

#[derive(Clone)]
pub struct Sheet {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Pixel>,
    /// Registration marks, kept apart because they must not get any bleed.
    pub marks: Vec<(usize, Pixel)>,
    /// What was under each mark, while the marks are painted on.
    pub under_marks: Vec<Pixel>,
    /// Colour profile to pass on to the finished file, if there was one.
    pub profile: Option<Vec<u8>>,
}

impl Sheet {
    pub fn new(width: usize, height: usize) -> Self {
        Self { width, height, pixels: vec![[0; 5]; width * height], marks: Vec::new(), under_marks: Vec::new(), profile: None }
    }
}

/// Puts a colour with opacity 0-1 on top of a pixel.
pub fn paint_over(under: &mut Pixel, ink: [f32; 4], opacity: f32) {
    if opacity <= 0.0 {
        return;
    }
    let below = f32::from(under[4]) / 255.0 * (1.0 - opacity);
    let total = opacity + below;
    for (channel, ink) in under.iter_mut().zip(ink) {
        *channel = ((ink * opacity + f32::from(*channel) * below) / total + 0.5).clamp(0.0, 255.0) as u8;
    }
    under[4] = (total * 255.0 + 0.5).min(255.0) as u8;
}
