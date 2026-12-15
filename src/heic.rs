//! HEIC pictures, as phones take them, read by Windows itself. That needs the HEIF image
//! extensions from the Microsoft Store, which most computers have.

use std::path::Path;

use image::RgbaImage;
use windows::{
    Win32::{
        Foundation::GENERIC_READ,
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory, WICConvertBitmapSource,
            WICDecodeMetadataCacheOnDemand,
        },
        System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
    },
    core::HSTRING,
};

pub fn is_heic(file: &Path) -> bool {
    file.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("heic") || kind.eq_ignore_ascii_case("heif"))
}

/// The pixels, and pixels per inch if the file says.
pub fn open(file: &Path) -> Result<(RgbaImage, Option<f64>), String> {
    let missing = "Windows can't read HEIC pictures yet. Install \"HEIF Image Extensions\" and \"HEVC Video \
                   Extensions\" from the Microsoft Store, or save the picture as JPG";
    // SAFETY: plain calls into Windows, with what they ask for.
    unsafe {
        // It is fine if this thread had it already.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(|e| e.message())?;
        let name = HSTRING::from(file.as_os_str());
        let decoder = factory
            .CreateDecoderFromFilename(&name, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            .map_err(|_| missing.to_string())?;
        let frame = decoder.GetFrame(0).map_err(|_| missing.to_string())?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).map_err(|e| e.message())?;
        let (mut dpi, mut other) = (0.0, 0.0);
        let dpi = frame.GetResolution(&mut dpi, &mut other).ok().map(|()| dpi).filter(|dpi| *dpi > 1.0 && *dpi != 96.0 && *dpi != 72.0);
        let pixels = WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &frame).map_err(|_| missing.to_string())?;
        let mut bytes = vec![0; w as usize * h as usize * 4];
        pixels.CopyPixels(std::ptr::null(), w * 4, &mut bytes).map_err(|e| format!("Can't read this picture ({})", e.message()))?;
        let picture = RgbaImage::from_raw(w, h, bytes).ok_or("This picture has no size")?;
        Ok((picture, dpi))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_reads_the_pixels_as_they_are() {
        // Windows reads more than HEIC the same way, and a PNG can be made here.
        let file = std::env::temp_dir().join(format!("bleed-maker-wic-{}.png", std::process::id()));
        let picture = image::RgbaImage::from_fn(30, 20, |x, y| image::Rgba([x as u8 * 8, y as u8 * 12, 100, if x < 5 { 0 } else { 255 }]));
        picture.save(&file).unwrap();
        let (read, _) = super::open(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read.dimensions(), (30, 20));
        assert_eq!(read.get_pixel(10, 7), picture.get_pixel(10, 7));
        assert_eq!(read.get_pixel(2, 2)[3], 0);
    }
}
