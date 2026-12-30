//! Takes images and files from the clipboard.
//!
//! A pasted image has no file of its own, and neither has one from a mail. It is kept as one in the folder for
//! temporary files while the app is open, so it works like any other image.

use std::{
    fs,
    io::{BufWriter, Write},
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use image::{
    ExtendedColorType, ImageEncoder,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use windows_sys::Win32::{
    Foundation::SYSTEMTIME,
    System::{Com::CoTaskMemFree, SystemInformation::GetLocalTime},
    UI::{
        Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_V},
        Shell::{FOLDERID_Pictures, SHGetKnownFolderPath},
    },
};

use crate::incoming;

pub enum Pasted {
    /// Files that were copied in another program.
    Files(Vec<PathBuf>),
    /// An image, now in a temporary file.
    Image(PathBuf),
}

/// What is on the clipboard, or why it can't be used.
pub fn paste() -> Result<Pasted, String> {
    const NOTHING: &str = "There is nothing to paste. Copy an image or a file first";
    let mut clipboard = arboard::Clipboard::new().map_err(|_| "Windows didn't let the app paste. Try again")?;
    if let Ok(files) = clipboard.get().file_list()
        && !files.is_empty()
    {
        return Ok(Pasted::Files(files.into_iter().flat_map(incoming::in_folder).collect()));
    }
    let files = incoming::from_clipboard();
    if !files.is_empty() {
        return Ok(Pasted::Files(files));
    }
    let image = clipboard.get_image().map_err(|why| match why {
        arboard::Error::ContentNotAvailable => NOTHING.to_string(),
        why => format!("Couldn't paste this image: {why}"),
    })?;
    let mut pixels = image.bytes.into_owned();
    make_visible(&mut pixels);
    keep(&folder(), &pixels, image.width, image.height)
        .map(Pasted::Image)
        .map_err(|why| format!("Couldn't keep the pasted image: {why}"))
}

/// Many programs leave the opacity at zero when they copy an image without any
/// see-through parts.
fn make_visible(pixels: &mut [u8]) {
    let (pixels, _) = pixels.as_chunks_mut::<4>();
    if pixels.iter().all(|pixel| pixel[3] == 0) {
        pixels.iter_mut().for_each(|pixel| pixel[3] = 255);
    }
}

fn keep(folder: &Path, pixels: &[u8], width: usize, height: usize) -> Result<PathBuf, String> {
    fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    // The time keeps the names apart, also from what was pasted another day.
    let time = now();
    let name = format!(
        "Pasted {}-{:02}-{:02} {:02}.{:02}.{:02}",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    );
    let names = (1..).map(|number| if number == 1 { format!("{name}.png") } else { format!("{name} {number}.png") });
    let mut places = names.map(|name| folder.join(name));
    let to = places.find(|place| !place.exists()).expect("there is always a free number");
    let file = fs::File::create(&to).map_err(|e| e.to_string())?;
    PngEncoder::new_with_quality(BufWriter::new(file), CompressionType::Fast, FilterType::Adaptive)
        .write_image(pixels, width as u32, height as u32, ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    Ok(to)
}

/// Keeps a file that isn't in a folder of its own, under the name it has.
pub fn keep_file(name: &str, contents: &[u8]) -> std::io::Result<PathBuf> {
    // The name goes into those of the results, so it stays as it is.
    let folders = (1..).map(|number| if number == 1 { folder() } else { folder().join(number.to_string()) });
    for folder in folders {
        fs::create_dir_all(&folder)?;
        let to = folder.join(name);
        match fs::File::create_new(&to) {
            Ok(mut file) => return file.write_all(contents).map(|()| to),
            // The same one again.
            Err(_) if fs::read(&to).is_ok_and(|old| old == contents) => return Ok(to),
            Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(why) => return Err(why),
        }
    }
    unreachable!("there is always a free number")
}

/// Removes a file that was only kept for as long as the app was open.
pub fn throw_away(file: &Path) {
    if is_pasted(file) {
        let _ = fs::remove_file(file);
        // Only works once it is empty.
        let _ = file.parent().map(fs::remove_dir);
    }
}

fn now() -> SYSTEMTIME {
    let mut time = SYSTEMTIME::default();
    // SAFETY: only fills in the struct.
    unsafe { GetLocalTime(&mut time) };
    time
}

/// Where pasted images are kept while the app is open.
fn folder() -> PathBuf {
    std::env::temp_dir().join("Bleed Maker pasted")
}

pub fn is_pasted(file: &Path) -> bool {
    file.starts_with(folder())
}

/// The artwork that pieces were taken from.
static TAKEN_FROM: Mutex<BTreeMap<PathBuf, PathBuf>> = Mutex::new(BTreeMap::new());

/// A place for a piece of this artwork, kept for as long as the app is open. What is
/// made from it goes where the files of the artwork itself go.
pub fn place_for_piece(artwork: &Path, name: &str, numbered: bool) -> std::io::Result<PathBuf> {
    fs::create_dir_all(folder())?;
    let mut all = TAKEN_FROM.lock().unwrap_or_else(|broken| broken.into_inner());
    let names = (1..).map(|number| if number == 1 && !numbered { format!("{name}.pdf") } else { format!("{name} {number}.pdf") });
    let mut places = names.map(|name| folder().join(name));
    let to = places.find(|place| !place.exists() && !all.contains_key(place)).expect("there is always a free number");
    all.insert(to.clone(), artwork.to_owned());
    Ok(to)
}

/// The file that a page or a piece was taken from, if it was.
pub fn taken_from(file: &Path) -> Option<PathBuf> {
    TAKEN_FROM.lock().unwrap_or_else(|broken| broken.into_inner()).get(file).cloned()
}

/// Where files made from something that is only kept while the app is open go.
pub fn home_of(file: &Path) -> PathBuf {
    let from = TAKEN_FROM.lock().unwrap_or_else(|broken| broken.into_inner()).get(file).cloned();
    match from {
        Some(artwork) if is_pasted(&artwork) => home_of(&artwork),
        Some(artwork) => artwork.parent().unwrap_or(Path::new("")).to_owned(),
        None => folder_for_results(),
    }
}

/// Where files made from pasted images go, as there is no artwork to put them
/// next to.
pub fn folder_for_results() -> PathBuf {
    let mut text = std::ptr::null_mut();
    // SAFETY: gives a text that ends with a zero, which is freed after copying.
    let pictures = unsafe {
        let found = SHGetKnownFolderPath(&FOLDERID_Pictures, 0, std::ptr::null_mut(), &mut text) == 0;
        let path = found.then(|| {
            let length = (0..).take_while(|&i| *text.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
        });
        CoTaskMemFree(text.cast());
        path
    };
    let home = || PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Pictures");
    pictures.map_or_else(home, PathBuf::from).join("Bleed Maker")
}

/// Whether Ctrl and V are down. The window library keeps this to itself when
/// files are on the clipboard.
pub fn keys_are_down() -> bool {
    // SAFETY: only reads the state of the keyboard.
    let down = |key: u16| unsafe { GetKeyState(i32::from(key)) } < 0;
    down(VK_CONTROL) && down(VK_V) && !down(VK_MENU)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_image_becomes_a_file() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-paste-{}", std::process::id()));
        // Without any opacity, it is all visible.
        let mut pixels = [10, 20, 30, 0].repeat(6);
        make_visible(&mut pixels);
        let first = keep(&folder, &pixels, 3, 2).unwrap();
        let second = keep(&folder, &pixels, 3, 2).unwrap();
        assert_ne!(first, second);
        let back = image::open(&first).unwrap().to_rgba8();
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!((back.dimensions(), back.get_pixel(2, 1).0), ((3, 2), [10, 20, 30, 255]));
        // See-through parts stay when there is something else.
        let mut pixels = [1, 2, 3, 0, 1, 2, 3, 200];
        make_visible(&mut pixels);
        assert_eq!(pixels, [1, 2, 3, 0, 1, 2, 3, 200]);
    }

    #[test]
    fn files_and_images_come_from_the_clipboard() {
        use windows_sys::Win32::System::StationsAndDesktops::{
            CreateWindowStationW, GetProcessWindowStation, GetUserObjectInformationW, SetProcessWindowStation, UOI_NAME,
        };
        // A clipboard just for this test, so the real one is left alone.
        // SAFETY: the station is made here and kept until the program ends.
        unsafe {
            let station = CreateWindowStationW(std::ptr::null(), 0, 0x37F, std::ptr::null());
            assert!(!station.is_null() && SetProcessWindowStation(station) != 0);
            let mut name = [0_u16; 64];
            let (now, size) = (GetProcessWindowStation(), size_of_val(&name) as u32);
            assert!(GetUserObjectInformationW(now, UOI_NAME, name.as_mut_ptr().cast(), size, &mut 0) != 0);
            let name = String::from_utf16_lossy(&name);
            assert!(!name.starts_with("WinSta0"), "this is the real clipboard");
        }
        let mut clipboard = arboard::Clipboard::new().unwrap();
        // It can still hold something from an earlier test.
        clipboard.clear().unwrap();
        assert!(paste().is_err());

        clipboard.set_text("only words").unwrap();
        assert!(paste().err().unwrap().contains("nothing to paste"));

        let here = PathBuf::from("Cargo.toml").canonicalize().unwrap();
        clipboard.set().file_list(&[&here]).unwrap();
        let Ok(Pasted::Files(files)) = paste() else { panic!("no files") };
        assert_eq!((files.len(), files[0].file_name()), (1, here.file_name()));

        let bytes = [200, 0, 0, 255, 0, 0, 0, 0].as_slice().into();
        clipboard.set_image(arboard::ImageData { width: 2, height: 1, bytes }).unwrap();
        let Ok(Pasted::Image(file)) = paste() else { panic!("no image") };
        let back = image::open(&file).unwrap().to_rgba8();
        fs::remove_file(&file).unwrap();
        assert!(is_pasted(&file));
        assert_eq!((back.get_pixel(0, 0).0, back.get_pixel(1, 0).0[3]), ([200, 0, 0, 255], 0));
        // What is made from it goes to a place that stays.
        let made = crate::settings::Saving::default().place(&file, " bleed", 1);
        assert_eq!(made.parent(), Some(&*folder_for_results()));
        assert!(made.to_string_lossy().ends_with(" bleed.pdf"), "{made:?}");
    }
}
